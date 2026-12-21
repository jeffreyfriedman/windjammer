//! The unreleased changelog: one file per entry in `registry/changelog/<section>/<name>.md` (registry/README.md), so
//! two changes never edit the same lines of `CHANGELOG.md`. `wj-docs changelog` renders the entries as the
//! `## [Unreleased]` section; `wj-docs changelog --release VERSION DATE` writes them into `CHANGELOG.md` as that
//! release and deletes the entry files.

use super::fragments;
use super::Ctx;

/// The section directories, in the order a release lists them (Keep a Changelog).
pub const SECTIONS: &[(&str, &str)] = &[("added", "Added"), ("changed", "Changed"), ("deprecated", "Deprecated"), ("removed", "Removed"), ("fixed", "Fixed"), ("security", "Security")];

/// The line in `CHANGELOG.md` under which a release is written.
pub const UNRELEASED: &str = "## [Unreleased]";

/// Every entry file, by section in release order, each section in file-name order; or every problem with the
/// directory (an unknown section, a misnamed entry, an entry that is not one bullet).
pub fn entries(ctx: &Ctx) -> Result<Vec<(&'static str, Vec<fragments::Fragment>)>, Vec<String>> {
    let dir = ctx.root.join("registry/changelog");
    let groups = fragments::groups(&dir)?;
    let mut problems = Vec::new();
    for g in &groups {
        if !SECTIONS.iter().any(|(d, _)| *d == g.stem) {
            problems.push(format!("{}: not a changelog section ({})", g.path.display(), SECTIONS.iter().map(|(d, _)| *d).collect::<Vec<_>>().join(", ")));
        }
    }
    let mut out = Vec::new();
    for (d, title) in SECTIONS {
        let Some(g) = groups.iter().find(|g| g.stem == *d) else { continue };
        match fragments::list(&g.path, "md") {
            Ok(frags) => {
                for f in &frags {
                    let text = std::fs::read_to_string(&f.path).unwrap_or_default();
                    let bullets = text.lines().filter(|l| l.starts_with("- ")).count();
                    if bullets != 1 || !text.starts_with("- ") || text.lines().any(|l| !l.is_empty() && !l.starts_with("- ") && !l.starts_with("  ")) {
                        problems.push(format!("{}: an entry is one `- ` bullet (continuation lines indented two spaces)", f.path.display()));
                    }
                }
                if !frags.is_empty() {
                    out.push((*title, frags));
                }
            }
            Err(p) => problems.extend(p),
        }
    }
    if problems.is_empty() {
        Ok(out)
    } else {
        Err(problems)
    }
}

/// The entries as changelog sections (`### Added` ...), without the release heading.
pub fn render(ctx: &Ctx) -> Result<String, Vec<String>> {
    let mut out = String::new();
    for (title, frags) in entries(ctx)? {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("### {title}\n"));
        for f in frags {
            let text = std::fs::read_to_string(&f.path).map_err(|e| vec![format!("{}: {e}", f.path.display())])?;
            out.push_str(text.trim_end());
            out.push('\n');
        }
    }
    Ok(out)
}

/// Write the entries into `CHANGELOG.md` as release `version` of `date` (below the `## [Unreleased]` pointer) and
/// delete the entry files. Returns how many entries were released.
pub fn release(ctx: &Ctx, version: &str, date: &str) -> Result<usize, Vec<String>> {
    let body = render(ctx)?;
    let n = entries(ctx)?.iter().map(|(_, f)| f.len()).sum();
    if n == 0 {
        return Err(vec!["registry/changelog/ has no entries to release".into()]);
    }
    let path = ctx.root.join("CHANGELOG.md");
    let text = std::fs::read_to_string(&path).map_err(|e| vec![format!("CHANGELOG.md: {e}")])?;
    let Some(at) = text.find("\n## [").and_then(|u| text[u + 1..].starts_with(UNRELEASED).then_some(u + 1)) else {
        return Err(vec![format!("CHANGELOG.md has no `{UNRELEASED}` line")]);
    };
    let next = text[at + UNRELEASED.len()..].find("\n## [").map_or(text.len(), |e| at + UNRELEASED.len() + e + 1);
    let mut new = text[..next].trim_end().to_string();
    new.push_str(&format!("\n\n## [{version}] - {date}\n\n{body}\n"));
    new.push_str(&text[next..]);
    std::fs::write(&path, new).map_err(|e| vec![format!("CHANGELOG.md: {e}")])?;
    for (_, frags) in entries(ctx)? {
        for f in frags {
            std::fs::remove_file(&f.path).map_err(|e| vec![format!("{}: {e}", f.path.display())])?;
        }
    }
    Ok(n)
}
