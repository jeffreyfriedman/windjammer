//! Which types a generated crate declares with `#[derive(Serialize)]`: the contract another crate's derive inference
//! needs (a struct holding a dependency's type may derive `Serialize` only when that type implements it). Read from the
//! generated Rust itself, the declarations the dependency publishes.

use std::path::Path;

/// `(type name, derives Serialize)` for every `struct` / `enum` item declared in `src`.
pub fn type_serde_derives_in_source(src: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut pending_serialize = false;
    for line in src.lines() {
        let t = line.trim();
        if t.starts_with("#[") {
            if t.starts_with("#[derive(") && t.contains("Serialize") {
                pending_serialize = true;
            }
            continue;
        }
        let item = t.strip_prefix("pub(crate) ").or_else(|| t.strip_prefix("pub ")).unwrap_or(t);
        let name = item.strip_prefix("struct ").or_else(|| item.strip_prefix("enum ")).map(|rest| {
            rest.split(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or("").to_string()
        });
        match name {
            Some(n) if !n.is_empty() => out.push((n, pending_serialize)),
            _ => {}
        }
        if !t.is_empty() && !t.starts_with("//") {
            pending_serialize = false;
        }
    }
    out
}

/// Every `.rs` file under `dir` (sorted, recursive).
fn rust_files_in_dir(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        crate::metadata::scan_stats::dir_listed();
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for p in entries.flatten().map(|e| e.path()) {
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|e| e == "rs") {
                files.push(p);
            }
        }
    }
    files.sort();
    files
}

/// [`type_serde_derives_in_source`] over every `.rs` file under `dir` (sorted, recursive).
pub fn type_serde_derives_in_dir(dir: &Path) -> Vec<(String, bool)> {
    rust_files_in_dir(dir).iter().filter_map(|f| std::fs::read_to_string(f).ok()).flat_map(|s| type_serde_derives_in_source(&s)).collect()
}

/// Every type name `src` declares: `struct`, `enum`, `union`, `trait` and `type` items. A glob import of the crate
/// (`use dep::ast::*`) can name exactly these.
pub fn declared_type_names_in_source(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in src.lines() {
        let t = line.trim();
        let item = t.strip_prefix("pub(crate) ").or_else(|| t.strip_prefix("pub ")).unwrap_or(t);
        let item = item.strip_prefix("unsafe ").unwrap_or(item);
        for kw in ["struct ", "enum ", "union ", "trait ", "type "] {
            if let Some(rest) = item.strip_prefix(kw) {
                let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                if !name.is_empty() {
                    out.push(name);
                }
                break;
            }
        }
    }
    out
}

/// [`declared_type_names_in_source`] over every `.rs` file under `dir`, sorted and deduplicated (the `declared_types` field).
pub fn declared_type_names_in_dir(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = rust_files_in_dir(dir).iter().filter_map(|f| std::fs::read_to_string(f).ok()).flat_map(|s| declared_type_names_in_source(&s)).collect();
    names.sort();
    names.dedup();
    names
}

/// The names among `derives` that derive `Serialize`, sorted and deduplicated (the `metadata.json` field).
pub fn serde_type_names(derives: &[(String, bool)]) -> Vec<String> {
    let mut names: Vec<String> = derives.iter().filter(|(_, s)| *s).map(|(n, _)| n.clone()).collect();
    names.sort();
    names.dedup();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_derives_of_structs_and_enums() {
        let src = "#[derive(Debug, Clone, Serialize, Deserialize)]\n#[serde(deny_unknown_fields)]\npub struct A {\n}\n\
                   #[derive(Debug, Clone)]\n#[repr(C)]\npub struct B {\n}\nenum C { X }\n#[derive(Serialize)]\npub enum D { Y }\n";
        assert_eq!(
            type_serde_derives_in_source(src),
            vec![("A".into(), true), ("B".into(), false), ("C".into(), false), ("D".into(), true)]
        );
    }

    #[test]
    fn declared_names_cover_every_kind_of_type_item() {
        let src = "pub struct A {\n}\npub(crate) enum B { X }\npub trait C {}\npub type D = A;\nfn not_a_type() {}\n";
        assert_eq!(declared_type_names_in_source(src), vec!["A", "B", "C", "D"]);
    }
}
