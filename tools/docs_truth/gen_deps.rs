//! Module dependency graph (`deps.md`, `deps.dot`): derived from `crate::<module>` references in `src/` and the layer
//! rules in `docs/MODULE_MAP.toml`. Published artifacts: built by `wj-docs gen --out`, never committed
//! (docs/design/generated-files-out-of-git.md). The scanner is the architecture tests' own (`tests/common/arch_scan.rs`).

use super::Ctx;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[path = "../../tests/common/arch_scan.rs"]
mod arch_scan;

#[derive(Deserialize, Debug)]
struct ModuleEntry {
    layer: String,
    allowed_imports: Vec<String>,
}

#[derive(Deserialize, Debug)]
struct ModuleMap {
    modules: BTreeMap<String, ModuleEntry>,
}

type Edges = BTreeMap<(String, String), u64>;

fn load_map(ctx: &Ctx) -> Result<ModuleMap, String> {
    let text = std::fs::read_to_string(ctx.root.join("docs/MODULE_MAP.toml")).map_err(|e| format!("docs/MODULE_MAP.toml: {e}"))?;
    toml::from_str(&text).map_err(|e| format!("docs/MODULE_MAP.toml: {e}"))
}

/// Edge counts between top-level modules: `(from, to) -> number of crate:: references`.
fn module_edges(ctx: &Ctx) -> Edges {
    let files = arch_scan::load_src_files(&ctx.root);
    let known: BTreeSet<String> = files.iter().filter_map(|f| arch_scan::top_module(&f.rel)).filter(|m| m != "lib").collect();
    let mut edges = Edges::new();
    for f in &files {
        let Some(from) = arch_scan::top_module(&f.rel).filter(|m| known.contains(m)) else { continue };
        for to in arch_scan::crate_refs(&f.code) {
            if to != from && known.contains(&to) {
                *edges.entry((from.clone(), to)).or_insert(0) += 1;
            }
        }
    }
    edges
}

fn layer_of<'a>(map: &'a ModuleMap, m: &str) -> &'a str {
    map.modules.get(m).map_or("?", |e| e.layer.as_str())
}

fn is_violation(map: &ModuleMap, from: &str, to: &str) -> bool {
    map.modules.get(from).is_some_and(|m| !m.allowed_imports.iter().any(|a| a == to))
}

pub fn deps_md(ctx: &Ctx) -> Result<String, String> {
    let (edges, map) = (module_edges(ctx), load_map(ctx)?);
    let rows: BTreeSet<&String> = edges.keys().map(|(f, _)| f).collect();
    let cols: BTreeSet<&String> = edges.keys().map(|(_, t)| t).collect();
    let mut s = String::from(
        "# Module dependency matrix\n\nCell = number of `crate::<column>` references inside the row module. `!` marks an edge the layer \
         rules in docs/MODULE_MAP.toml do not allow (tracked in docs/architecture-allowlist.toml).\n\n",
    );
    s.push_str("| from \\ to |");
    cols.iter().for_each(|c| s.push_str(&format!(" {c} |")));
    s.push_str("\n|---|");
    cols.iter().for_each(|_| s.push_str("---:|"));
    s.push('\n');
    for r in &rows {
        s.push_str(&format!("| **{r}** ({}) |", layer_of(&map, r)));
        for c in &cols {
            s.push_str(&match edges.get(&((*r).clone(), (*c).clone())) {
                Some(n) if is_violation(&map, r, c) => format!(" {n}! |"),
                Some(n) => format!(" {n} |"),
                None => " |".to_string(),
            });
        }
        s.push('\n');
    }
    Ok(s)
}

pub fn deps_dot(ctx: &Ctx) -> Result<String, String> {
    let (edges, map) = (module_edges(ctx), load_map(ctx)?);
    let mut s = String::from("digraph deps {\n  rankdir=BT;\n  node [shape=box,fontsize=10];\n");
    let mut by_layer: BTreeMap<&str, Vec<&String>> = BTreeMap::new();
    for (name, m) in &map.modules {
        by_layer.entry(m.layer.as_str()).or_default().push(name);
    }
    for (layer, names) in &by_layer {
        s.push_str(&format!("  subgraph cluster_{layer} {{\n    label=\"{layer}\";\n"));
        names.iter().for_each(|n| s.push_str(&format!("    \"{n}\";\n")));
        s.push_str("  }\n");
    }
    for ((from, to), n) in &edges {
        let attrs = if is_violation(&map, from, to) { ",color=red,fontcolor=red" } else { "" };
        s.push_str(&format!("  \"{from}\" -> \"{to}\" [label=\"{n}\"{attrs}];\n"));
    }
    s.push_str("}\n");
    Ok(s)
}
