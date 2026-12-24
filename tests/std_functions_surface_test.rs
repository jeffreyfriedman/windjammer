//! `src/stdlib_surface/std_functions_table.rs` lists, per std module, every function some engine provides, and every
//! other item (type, trait, constant, module, re-export) a module declares. This gate recomputes both tables from the
//! sources and fails on drift; `WJ_UPDATE_STD_FUNCTIONS=1` rewrites them.
//! Function sources: top-level `fn`s of `std/<m>.wj` and `std/<m>/**/*.wj`, `pub fn`s at the top of
//! `crates/windjammer-runtime/src/<m>.rs` / `<m>_mod.rs`, and interpreter builtins registered as `func("<m>::f", ..)`.
//! Item sources: top-level items of the same `std/` files, and the top-level `pub` items and `pub use` re-exports of
//! the runtime file. A module is listed in the item table only when its runtime file exists and every name it exports
//! can be read from its text: a glob re-export (`pub use x::*`) or a `macro_rules!` that expands to a `pub` item
//! leaves the module out, and `wj check` then judges no import from it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const SKIP: &[&str] = &["runtime", "basic_test", "test_simple"];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            files(&p, ext, out);
        } else if p.extension().is_some_and(|x| x == ext) {
            out.push(p);
        }
    }
}

fn ident(s: &str) -> Option<String> {
    let id: String = s.chars().take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_').collect();
    (id.starts_with(|c: char| c.is_ascii_lowercase() || c == '_')).then_some(id)
}

/// Names declared by lines `[pub ][async ]fn name` at column 0 (`pub` required when `need_pub`).
fn top_fns(text: &str, need_pub: bool) -> Vec<String> {
    text.lines()
        .filter_map(|l| {
            let (l, is_pub) = match l.strip_prefix("pub ") {
                Some(r) => (r, true),
                None => (l, false),
            };
            if need_pub && !is_pub {
                return None;
            }
            ident(l.strip_prefix("async ").unwrap_or(l).strip_prefix("fn ")?)
        })
        .collect()
}

/// Item keywords other than `fn` that declare a name a `use` can import.
const ITEM_KEYWORDS: &[&str] = &["struct", "enum", "trait", "type", "const", "static", "mod"];

fn item_ident(s: &str) -> Option<String> {
    let id: String = s.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    (id.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')).then_some(id)
}

/// Names declared by lines `[pub ]<keyword> Name` at column 0 (`pub` required when `need_pub`).
fn top_items(text: &str, need_pub: bool) -> Vec<String> {
    text.lines()
        .filter_map(|l| {
            let (l, is_pub) = match l.strip_prefix("pub ") {
                Some(r) => (r, true),
                None => (l, false),
            };
            if need_pub && !is_pub {
                return None;
            }
            ITEM_KEYWORDS.iter().find_map(|k| item_ident(l.strip_prefix(k)?.strip_prefix(' ')?))
        })
        .collect()
}

/// The names bound by one `use` tree (`a::b::C`, `a::C as D`, `a::{b, c::{D, E}}`, `a::{self}`); `None` for a glob.
fn use_tree_names(tree: &str, out: &mut Vec<String>) -> Option<()> {
    let tree = tree.trim();
    if tree.is_empty() {
        return Some(());
    }
    if let Some(open) = tree.find('{') {
        let prefix = tree[..open].trim_end_matches("::");
        let inner = tree[open + 1..].strip_suffix('}')?;
        let (mut depth, mut start) = (0usize, 0usize);
        for (i, c) in inner.char_indices() {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                ',' if depth == 0 => {
                    use_tree_names_in(prefix, &inner[start..i], out)?;
                    start = i + 1;
                }
                _ => {}
            }
        }
        return use_tree_names_in(prefix, &inner[start..], out);
    }
    if tree.ends_with('*') {
        return None;
    }
    let bound = match tree.split_once(" as ") {
        Some((_, alias)) => alias.trim(),
        None => tree.rsplit("::").next().unwrap_or(tree),
    };
    out.extend(item_ident(bound));
    Some(())
}

fn use_tree_names_in(prefix: &str, element: &str, out: &mut Vec<String>) -> Option<()> {
    match element.trim() {
        "self" => {
            out.extend(item_ident(prefix.rsplit("::").next().unwrap_or(prefix)));
            Some(())
        }
        e => use_tree_names(e, out),
    }
}

/// The names a Rust file re-exports with top-level `pub use .. ;` (one statement may span lines); `None` when one of
/// them is a glob, whose names cannot be read from the text.
fn reexports(text: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut rest = text;
    let mut first = true;
    while let Some(i) = if std::mem::take(&mut first) && rest.starts_with("pub use ") { Some(0) } else { rest.find("\npub use ").map(|i| i + 1) } {
        let stmt = &rest[i + "pub use ".len()..];
        let end = stmt.find(';')?;
        let tree: String = stmt[..end].split_whitespace().collect::<Vec<_>>().join(" ");
        use_tree_names(&tree.replace("{ ", "{").replace(" }", "}").replace(", ", ","), &mut out)?;
        rest = &stmt[end..];
    }
    Some(out)
}

/// True when a `macro_rules!` body in `text` declares a `pub` item: the names it exports are not on any line.
fn macro_exports_pub_item(text: &str) -> bool {
    text.match_indices("macro_rules!").any(|(i, _)| {
        let Some(open) = text[i..].find('{').map(|o| i + o) else { return false };
        let mut depth = 0usize;
        let mut end = text.len();
        for (j, c) in text[open..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = open + j;
                        break;
                    }
                }
                _ => {}
            }
        }
        let body = &text[open..end];
        ["fn", "struct", "enum", "trait", "type", "const", "static", "mod", "use"].iter().any(|k| body.contains(&format!("pub {k} ")))
    })
}

/// Per std module with a runtime file whose exports can all be read: every non-function item it declares.
fn compute_items() -> BTreeMap<String, BTreeSet<String>> {
    let r = root();
    let mut out = BTreeMap::new();
    for m in compute().keys() {
        let runtime: Vec<String> = [format!("{m}.rs"), format!("{m}_mod.rs")]
            .iter()
            .filter_map(|p| std::fs::read_to_string(r.join("crates/windjammer-runtime/src").join(p)).ok())
            .collect();
        if runtime.is_empty() || runtime.iter().any(|t| macro_exports_pub_item(t)) {
            continue;
        }
        let mut items = BTreeSet::new();
        let mut readable = true;
        for text in &runtime {
            items.extend(top_items(text, true));
            match reexports(text) {
                Some(names) => items.extend(names),
                None => readable = false,
            }
        }
        if !readable {
            continue;
        }
        let mut wj = vec![r.join("std").join(format!("{m}.wj"))];
        files(&r.join("std").join(m), "wj", &mut wj);
        for p in wj {
            items.extend(top_items(&std::fs::read_to_string(&p).unwrap_or_default(), false));
        }
        out.insert(m.clone(), items);
    }
    out
}

fn compute() -> BTreeMap<String, BTreeSet<String>> {
    let r = root();
    let mut modules = BTreeSet::new();
    for e in std::fs::read_dir(r.join("std")).unwrap().flatten() {
        let p = e.path();
        let name = if p.is_dir() { p.file_name() } else if p.extension().is_some_and(|x| x == "wj") { p.file_stem() } else { None };
        if let Some(n) = name {
            modules.insert(n.to_string_lossy().to_string());
        }
    }
    let mut interp = Vec::new();
    files(&r.join("src/interpreter"), "rs", &mut interp);
    let interp: Vec<String> = interp.iter().map(|p| std::fs::read_to_string(p).unwrap()).collect();
    let mut out = BTreeMap::new();
    for m in modules.iter().filter(|m| !SKIP.contains(&m.as_str())) {
        let mut fns = BTreeSet::new();
        let mut wj = vec![r.join("std").join(format!("{m}.wj"))];
        files(&r.join("std").join(m), "wj", &mut wj);
        for p in wj {
            fns.extend(top_fns(&std::fs::read_to_string(&p).unwrap_or_default(), false));
        }
        for p in [format!("{m}.rs"), format!("{m}_mod.rs")] {
            let text = std::fs::read_to_string(r.join("crates/windjammer-runtime/src").join(p)).unwrap_or_default();
            fns.extend(top_fns(&text, true));
        }
        let needle = format!("func(\"{m}::");
        for text in &interp {
            for (i, _) in text.match_indices(&needle) {
                let rest = &text[i + needle.len()..];
                if let Some(id) = ident(rest).filter(|id| rest[id.len()..].starts_with('"')) {
                    fns.insert(id);
                }
            }
        }
        if !fns.is_empty() {
            out.insert(m.clone(), fns);
        }
    }
    out
}

fn render_table(s: &mut String, name: &str, t: &BTreeMap<String, BTreeSet<String>>) {
    s.push_str(&format!("pub static {name}: &[(&str, &[&str])] = &[\n"));
    for (m, fs) in t {
        let list: Vec<String> = fs.iter().map(|f| format!("\"{f}\"")).collect();
        s.push_str(&format!("    (\"{m}\", &[{}]),\n", list.join(", ")));
    }
    s.push_str("];\n");
}

/// Gaps of the compiled runtime that a compiled build still accepts, or refuses with a message of its own: `random::range`
/// is lowered to another runtime function, `async` is lowered from the language's own forms, and a build refuses every
/// use of `std::mcp` (`cli/build_caps.rs`).
fn lowered_or_refused(module: &str, name: &str) -> bool {
    matches!((module, name), ("random", "range") | ("async" | "mcp", _))
}

/// The functions the interpreter runs and the compiled runtime lacks: `tests/std_runtime_gaps.txt`, which
/// `std_runtime_parity_test` keeps equal to the sources, without its method lines (`module::Type::method`).
fn compute_interpreted_only() -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for line in std::fs::read_to_string(root().join("tests/std_runtime_gaps.txt")).unwrap().lines() {
        if line.starts_with('#') {
            continue;
        }
        let Some((module, name)) = line.trim().split_once("::") else { continue };
        if !name.contains("::") && !SKIP.contains(&module) && !lowered_or_refused(module, name) {
            out.entry(module.to_string()).or_default().insert(name.to_string());
        }
    }
    out
}

fn render(
    t: &BTreeMap<String, BTreeSet<String>>,
    items: &BTreeMap<String, BTreeSet<String>>,
    interpreted_only: &BTreeMap<String, BTreeSet<String>>,
) -> String {
    let mut s = String::from(
        "//! GENERATED by tests/std_functions_surface_test.rs (WJ_UPDATE_STD_FUNCTIONS=1): do not edit.\n\
         //! Every function a std module provides in some engine: top-level `fn`s of `std/<m>.wj` and `std/<m>/**/*.wj`,\n\
         //! `pub fn`s of `crates/windjammer-runtime/src/<m>.rs` (or `<m>_mod.rs`), and interpreter builtins `\"<m>::f\"`.\n\n",
    );
    render_table(&mut s, "STD_FUNCTIONS", t);
    s.push_str(
        "\n/// Every other item a std module declares (types, traits, constants, modules, `pub use` re-exports), for the\n\
         /// modules whose runtime file exists and exports no name that cannot be read from its text.\n",
    );
    render_table(&mut s, "STD_ITEMS", items);
    s.push_str("\n/// The functions the interpreter runs and the compiled runtime lacks (from `tests/std_runtime_gaps.txt`).\n");
    render_table(&mut s, "INTERPRETED_ONLY", interpreted_only);
    s
}

#[test]
fn std_function_table_is_fresh() {
    let want = compute();
    let want_items = compute_items();
    let want_interpreted = compute_interpreted_only();
    assert!(want.get("strings").is_some_and(|s| s.contains("trim")), "the scan must find std::strings::trim");
    assert!(want_items.get("fs").is_some_and(|s| s.contains("Metadata")), "the scan must find std::fs::Metadata");
    if std::env::var_os("WJ_UPDATE_STD_FUNCTIONS").is_some() {
        std::fs::write(root().join("src/stdlib_surface/std_functions_table.rs"), render(&want, &want_items, &want_interpreted)).unwrap();
        return;
    }
    let have_interpreted: BTreeMap<String, BTreeSet<String>> = windjammer::stdlib_surface::std_functions::INTERPRETED_ONLY
        .iter()
        .map(|(m, fs)| (m.to_string(), fs.iter().map(|f| f.to_string()).collect()))
        .collect();
    assert!(
        have_interpreted == want_interpreted,
        "src/stdlib_surface/std_functions_table.rs is stale; regenerate: WJ_UPDATE_STD_FUNCTIONS=1 cargo test --release --test all std_function_table_is_fresh"
    );
    let have_items: BTreeMap<String, BTreeSet<String>> = windjammer::stdlib_surface::std_functions::STD_ITEMS
        .iter()
        .map(|(m, is)| (m.to_string(), is.iter().map(|i| i.to_string()).collect()))
        .collect();
    assert!(
        have_items == want_items,
        "src/stdlib_surface/std_functions_table.rs is stale; regenerate: WJ_UPDATE_STD_FUNCTIONS=1 cargo test --release --test all std_function_table_is_fresh"
    );
    let have: BTreeMap<String, BTreeSet<String>> = windjammer::stdlib_surface::std_functions::STD_FUNCTIONS
        .iter()
        .map(|(m, fs)| (m.to_string(), fs.iter().map(|f| f.to_string()).collect()))
        .collect();
    assert!(
        have == want,
        "src/stdlib_surface/std_functions_table.rs is stale; regenerate: WJ_UPDATE_STD_FUNCTIONS=1 cargo test --release --test all std_function_table_is_fresh"
    );
}

#[test]
fn scanner_reads_each_source_kind() {
    assert_eq!(top_fns("fn a() {}\npub fn b() {}\n    fn nested() {}\npub async fn c()\n", false), ["a", "b", "c"]);
    assert_eq!(top_fns("fn a() {}\npub fn b() {}\n", true), ["b"]);
    assert_eq!(top_items("pub struct A {}\nstruct B;\n    pub enum Nested {}\npub const C: i64 = 1;\npub mod d;\n", true), ["A", "C", "d"]);
    assert_eq!(top_items("struct A {\n}\nenum B {\n}\n", false), ["A", "B"]);
    assert_eq!(
        reexports("pub use std::path::Path;\npub use serde_json::Value as JsonValue;\npub use std::sync::{\n    atomic, Arc, mpsc::{Sender, Receiver},\n};\npub use a::{self};\n"),
        Some(["Path", "JsonValue", "atomic", "Arc", "Sender", "Receiver", "a"].map(String::from).to_vec())
    );
    assert_eq!(reexports("pub use std::collections::*;\n"), None, "a glob's names cannot be read");
    assert!(macro_exports_pub_item("macro_rules! m {\n    () => {\n        pub fn made() {}\n    };\n}\n"));
    assert!(!macro_exports_pub_item("macro_rules! m {\n    ($t:ty) => {\n        impl X for $t {}\n    };\n}\n"));
}
