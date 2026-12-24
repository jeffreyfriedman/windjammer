//! The `VecBody` write chokepoint (`src/interpreter/vecbody.rs`): its storage is private, so every write passes a
//! method that bumps the body's write generation, and a device mirror keyed by `(body_id, gen)` can never serve stale
//! data. The compiler enforces the privacy; this scan catches the edit that reopens it (a `pub` or `pub(crate)` on
//! the storage) and any code outside the module that names the storage or matches its variants.

use std::path::{Path, PathBuf};

const CHOKEPOINT: &str = "src/interpreter/vecbody.rs";

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("read {}: {e}", dir.display())) {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|x| x == "rs") {
            out.push(path);
        }
    }
}

/// Lines of `src` without `//` comments (a comment may mention the variants).
fn code_lines(src: &str) -> impl Iterator<Item = (usize, &str)> {
    src.lines().enumerate().map(|(i, l)| (i + 1, l.split("//").next().unwrap_or(""))).filter(|(_, l)| !l.trim().is_empty())
}

/// Names of the storage that only the chokepoint module may use.
const STORAGE_NAMES: &[&str] = &["VecBody::Values", "VecBody::Packed", "Repr::Values", "Repr::Packed", "vecbody::Repr"];

fn outside_hits(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    rust_files(&root.join("src"), &mut files);
    let mut hits = Vec::new();
    for f in files {
        let rel = f.strip_prefix(root).unwrap_or(&f).to_string_lossy().replace('\\', "/");
        if rel == CHOKEPOINT {
            continue;
        }
        let src = std::fs::read_to_string(&f).unwrap_or_default();
        for (n, line) in code_lines(&src) {
            for name in STORAGE_NAMES {
                if line.contains(name) {
                    hits.push(format!("{rel}:{n}: names `{name}`: write through VecBody's methods (packed_mut, values_mut, set_value, push_value)"));
                }
            }
        }
    }
    hits
}

/// The declarations in the chokepoint module that must stay private.
fn reopened(src: &str) -> Vec<String> {
    let mut hits = Vec::new();
    let body = src.split("#[cfg(test)]").next().unwrap_or(src);
    let mut in_struct = false;
    for (n, line) in code_lines(body) {
        let t = line.trim_start();
        if t.contains("enum Repr") && t.starts_with("pub") {
            hits.push(format!("{CHOKEPOINT}:{n}: the storage enum `Repr` must stay private"));
        }
        if t.starts_with("pub struct VecBody") {
            in_struct = true;
            continue;
        }
        if in_struct {
            if t.starts_with('}') {
                in_struct = false;
            } else if t.starts_with("pub") {
                hits.push(format!("{CHOKEPOINT}:{n}: a field of `VecBody` must stay private: `{}`", t.trim_end()));
            }
        }
    }
    hits
}

#[test]
fn vecbody_storage_is_reached_only_through_the_chokepoint() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut hits = outside_hits(root);
    let src = std::fs::read_to_string(root.join(CHOKEPOINT)).expect("read the chokepoint module");
    assert!(src.contains("pub struct VecBody {") && src.contains("enum Repr {"), "the chokepoint module changed shape: update this scan");
    hits.extend(reopened(&src));
    assert!(hits.is_empty(), "VecBody storage reached outside the write chokepoint:\n{}", hits.join("\n"));
}

/// The scan's own oracle: it must see the shapes it exists to refuse.
#[test]
fn vecbody_chokepoint_scan_sees_violations() {
    let opened = "pub struct VecBody {\n    pub(crate) repr: Repr,\n    gen: u64,\n}\npub(crate) enum Repr {\n";
    assert_eq!(reopened(opened).len(), 2, "{:?}", reopened(opened));
    assert!(reopened("pub struct VecBody {\n    repr: Repr,\n}\nenum Repr {\n").is_empty());
    let line = "    let VecBody::Packed(p, cache) = Rc::make_mut(xs) else { return None };";
    assert!(code_lines(line).any(|(_, l)| STORAGE_NAMES.iter().any(|n| l.contains(n))));
    assert!(!code_lines("// VecBody::Packed in a comment").any(|(_, l)| STORAGE_NAMES.iter().any(|n| l.contains(n))));
}
