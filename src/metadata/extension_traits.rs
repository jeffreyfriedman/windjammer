//! The extension traits a generated crate declares (an inherent `impl` on a dependency's type lowers to one,
//! `codegen::rust::extension_trait_lowering`). A dependent crate imports each with `use dep::path::Trait as _;`:
//! Rust resolves a method call only through a trait in scope, and the interpreter has no such step. Read from the
//! generated Rust itself, like `type_derives`.

use std::path::Path;

use crate::codegen::rust::extension_trait_lowering::EXTENSION_TRAIT_MARKER;

/// Names of the extension traits declared in `src`, in order.
pub fn extension_traits_in_source(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut marked = false;
    for line in src.lines() {
        let t = line.trim();
        if t == EXTENSION_TRAIT_MARKER {
            marked = true;
        } else if marked && t.starts_with("#[") {
            continue;
        } else if marked {
            let item = t.strip_prefix("pub trait ").or_else(|| t.strip_prefix("trait "));
            if let Some(name) = item.map(|r| r.split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or("")) {
                if !name.is_empty() {
                    out.push(name.to_string());
                }
            }
            marked = false;
        }
    }
    out
}

/// `module::path::Trait` for every extension trait under `dir` (sorted, deduplicated). The module path is the file's
/// place in the generated tree (`optim.rs` is `optim`, `a/mod.rs` is `a`, the root files are the crate itself).
pub fn extension_traits_in_dir(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        crate::metadata::scan_stats::dir_listed();
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for p in entries.flatten().map(|e| e.path()) {
            if p.is_dir() {
                // A nested cargo project (`target/`) holds no module of this crate.
                if p.file_name().is_some_and(|n| n != "target") {
                    stack.push(p);
                }
            } else if p.extension().is_some_and(|e| e == "rs") {
                let Ok(src) = std::fs::read_to_string(&p) else { continue };
                let traits = extension_traits_in_source(&src);
                if traits.is_empty() {
                    continue;
                }
                let Ok(rel) = p.strip_prefix(dir) else { continue };
                let mut segs: Vec<String> =
                    rel.with_extension("").components().filter_map(|c| c.as_os_str().to_str().map(String::from)).collect();
                if segs.last().is_some_and(|l| matches!(l.as_str(), "mod" | "lib" | "main")) {
                    segs.pop();
                }
                for t in traits {
                    let mut path = segs.clone();
                    path.push(t);
                    out.push(path.join("::"));
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_marked_traits_only() {
        let src = format!("pub trait Plain {{\n}}\n{EXTENSION_TRAIT_MARKER}\n#[allow(non_camel_case_types)]\npub trait GraphExt_optim {{\n}}\n");
        assert_eq!(extension_traits_in_source(&src), vec!["GraphExt_optim".to_string()]);
    }
}
