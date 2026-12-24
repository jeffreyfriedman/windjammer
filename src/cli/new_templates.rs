//! Project templates embedded in the binary at compile time.
//!
//! `wj new` must work from an installed binary in any directory, so templates are
//! never read from disk at runtime. The test `embedded_table_covers_templates_dir`
//! fails if a file is added under `templates/` without being listed here.

/// `(template, path relative to the project root, contents)`.
/// Contents may contain `{{PROJECT_NAME}}`.
pub const EMBEDDED: &[(&str, &str, &str)] = &[
    (
        "cli",
        "src/main.wj",
        include_str!("../../templates/cli/main.wj"),
    ),
    (
        "cli",
        "wj.toml",
        include_str!("../../templates/cli/wj.toml"),
    ),
    (
        "cli",
        ".gitignore",
        include_str!("../../templates/cli/gitignore"),
    ),
    (
        "cli",
        "README.md",
        include_str!("../../templates/cli/README.md"),
    ),
    (
        "web",
        "src/main.wj",
        include_str!("../../templates/web/main.wj"),
    ),
    (
        "web",
        "wj.toml",
        include_str!("../../templates/web/wj.toml"),
    ),
    (
        "web",
        ".gitignore",
        include_str!("../../templates/web/gitignore"),
    ),
    (
        "web",
        "README.md",
        include_str!("../../templates/web/README.md"),
    ),
    (
        "lib",
        "src/lib.wj",
        include_str!("../../templates/lib/lib.wj"),
    ),
    (
        "lib",
        "wj.toml",
        include_str!("../../templates/lib/wj.toml"),
    ),
    (
        "lib",
        ".gitignore",
        include_str!("../../templates/lib/gitignore"),
    ),
    (
        "lib",
        "README.md",
        include_str!("../../templates/lib/README.md"),
    ),
    (
        "wasm",
        "src/main.wj",
        include_str!("../../templates/wasm/main.wj"),
    ),
    (
        "wasm",
        "wj.toml",
        include_str!("../../templates/wasm/wj.toml"),
    ),
    (
        "wasm",
        ".gitignore",
        include_str!("../../templates/wasm/gitignore"),
    ),
    (
        "wasm",
        "README.md",
        include_str!("../../templates/wasm/README.md"),
    ),
    (
        "wasm",
        "www/index.html",
        include_str!("../../templates/wasm/www/index.html"),
    ),
];

pub const TEMPLATE_NAMES: &[&str] = &["cli", "web", "lib", "wasm"];

/// Map an on-disk template file (relative to `templates/<name>/`) to its project path.
#[cfg(test)]
fn project_path_for(rel: &str) -> String {
    match rel {
        "main.wj" | "lib.wj" => format!("src/{rel}"),
        "gitignore" => ".gitignore".to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, base, out);
            } else {
                out.push(
                    p.strip_prefix(base)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }

    #[test]
    fn embedded_table_covers_templates_dir() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("templates");
        for name in TEMPLATE_NAMES {
            let mut files = Vec::new();
            walk(&root.join(name), &root.join(name), &mut files);
            for f in files {
                let want = project_path_for(&f);
                let hit = EMBEDDED.iter().find(|(t, p, _)| t == name && *p == want);
                let (_, _, body) = hit.unwrap_or_else(|| {
                    panic!("templates/{name}/{f} is not embedded in new_templates.rs")
                });
                let disk = std::fs::read_to_string(root.join(name).join(&f)).unwrap();
                assert_eq!(
                    *body, disk,
                    "embedded copy of templates/{name}/{f} is stale"
                );
            }
        }
        for (t, p, _) in EMBEDDED {
            assert!(TEMPLATE_NAMES.contains(t), "unknown template {t} ({p})");
        }
    }

    /// `wj new` writes these bodies verbatim, and `include_str!` embeds whatever the checkout holds. A Windows
    /// checkout with `core.autocrlf=true` used to turn every template into CRLF, so a fresh project failed `wj fmt
    /// --check` and the installed-binary smoke tests (t-77cc01). `.gitattributes` pins `templates/**` to LF; this
    /// catches a template that still reaches the binary with a `\r`.
    #[test]
    fn embedded_templates_have_lf_line_endings() {
        for (template, path, body) in EMBEDDED {
            assert!(
                !body.contains('\r'),
                "templates/{template} ({path}) was embedded with CRLF line endings; \
                 `.gitattributes` must keep `templates/** text eol=lf` (t-64faa0)"
            );
        }
    }

    /// The rule itself, checked on every OS: on Linux and macOS a checkout is LF either way, so without this a
    /// deleted rule would only show up on a Windows machine.
    #[test]
    fn gitattributes_pins_templates_to_lf() {
        let attrs = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(".gitattributes"))
            .expect("read .gitattributes");
        assert!(
            attrs.lines().any(|l| l.split_whitespace().collect::<Vec<_>>() == ["templates/**", "text", "eol=lf"]),
            "`.gitattributes` must contain `templates/** text eol=lf`: `wj new` embeds the templates byte for byte, \
             and a CRLF checkout breaks fmt on the generated project (t-64faa0)"
        );
    }

    /// ADR-0021 (owner decision D-ffi): `ffi` is denied by default, so a template whose sources declare an `extern fn`
    /// (a host bridge) must ship the exact `[capabilities] ffi` line that lets it run.
    #[test]
    fn templates_with_a_host_bridge_grant_ffi() {
        for (template, path, body) in EMBEDDED {
            if path.ends_with(".wj") && body.lines().any(|l| l.trim_start().starts_with("extern fn") || l.trim_start().starts_with("pub extern fn")) {
                let manifest = EMBEDDED.iter().find(|(t, p, _)| t == template && *p == "wj.toml").map(|(_, _, b)| *b).unwrap_or("");
                assert!(
                    manifest.contains("[capabilities]") && manifest.contains("ffi"),
                    "template {template}: {path} declares an extern fn, so wj.toml needs `[capabilities]` with an `ffi = [..]` line"
                );
            }
        }
    }
}
