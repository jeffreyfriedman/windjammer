//! Offline docs index and search behind `wj docs <query>` and the MCP `docs_search` tool.
//!
//! The index is built in memory, per call, from sources compiled into the binary: the std modules (already
//! embedded for the compiler, read through `crate::stdlib_scanner::embedded_sources`), `agent_index/builtins.txt`, `examples/verified/*.wj`,
//! `docs/agent/*.md` (`build.rs`, `embed_docs_sources`) and the error registry. Every build answers the same way in every
//! directory, with no network, no checkout and no generated file: nothing is read from the build machine's paths or the
//! current directory. `wj agent-index` still writes the same index to `docs_index.json` for tools that read JSON.

use anyhow::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DocEntry {
    /// `stdlib`, `builtin`, `intrinsic`-style kinds from builtins.txt, `example`, `guide` or `error`.
    pub kind: String,
    pub name: String,
    pub module: String,
    pub signature: String,
    pub summary: String,
    /// Repository-relative file the entry came from.
    pub source: String,
    pub tags: Vec<String>,
}

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/docs_sources_generated.rs"));
}

/// The texts the index is built from: `(path relative to its directory, text)` per file.
pub struct IndexSources {
    /// `std/**/*.wj`, relative to `std/`.
    pub std: Vec<(String, String)>,
    /// `agent_index/builtins.txt`.
    pub builtins: String,
    /// `examples/verified/*.wj`, by file name.
    pub examples: Vec<(String, String)>,
    /// `docs/agent/*.md`, by file name.
    pub guides: Vec<(String, String)>,
}

impl IndexSources {
    /// The sources compiled into this binary.
    pub fn embedded() -> IndexSources {
        let std = crate::stdlib_scanner::embedded_sources::embedded_std_wj();
        let own = |files: &[(&str, &str)]| -> Vec<(String, String)> {
            files
                .iter()
                .map(|(n, t)| (n.to_string(), t.to_string()))
                .collect()
        };
        IndexSources {
            std,
            builtins: embedded::BUILTINS.to_string(),
            examples: own(embedded::VERIFIED_EXAMPLES),
            guides: own(embedded::DOCS_AGENT),
        }
    }
}

/// The index `wj docs` and the MCP `docs_search` tool search, built from [`IndexSources::embedded`] (no process-wide
/// cache: a caller that searches more than once keeps the returned index).
pub fn embedded_index() -> Vec<DocEntry> {
    index_of(IndexSources::embedded())
}

/// Rank entries for `query` (whitespace-separated terms, case-insensitive; all terms must match somewhere).
pub fn search<'a>(entries: &'a [DocEntry], query: &str, limit: usize) -> Vec<&'a DocEntry> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(|t| t.to_lowercase())
        .collect();
    if terms.is_empty() {
        return vec![];
    }
    let mut scored: Vec<(i32, &DocEntry)> = entries
        .iter()
        .filter_map(|e| {
            let name = e.name.to_lowercase();
            let module = e.module.to_lowercase();
            let sig = e.signature.to_lowercase();
            let sum = e.summary.to_lowercase();
            let tags: Vec<String> = e.tags.iter().map(|t| t.to_lowercase()).collect();
            let mut total = 0;
            for t in &terms {
                let mut s = 0;
                if name == *t {
                    s += 10;
                } else if name.contains(t.as_str()) {
                    s += 5;
                }
                if tags.iter().any(|g| g == t) {
                    s += 4;
                } else if tags.iter().any(|g| g.contains(t.as_str())) {
                    s += 2;
                }
                if module == *t {
                    s += 3;
                }
                if sig.contains(t.as_str()) {
                    s += 2;
                }
                if sum.contains(t.as_str()) {
                    s += 1;
                }
                if s == 0 {
                    return None;
                }
                total += s;
            }
            // Guides and builtins first on ties: they are the most useful for a model.
            let kind_bonus = match e.kind.as_str() {
                "guide" => 2,
                "example" => 0,
                _ => 1,
            };
            Some((total * 10 + kind_bonus, e))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
    scored.into_iter().take(limit).map(|(_, e)| e).collect()
}

pub fn format_entry(e: &DocEntry) -> String {
    let mut s = format!("[{}] {}", e.kind, if e.signature.is_empty() { &e.name } else { &e.signature });
    if !e.module.is_empty() {
        s.push_str(&format!("  ({})", e.module));
    }
    if !e.summary.is_empty() {
        s.push_str(&format!("\n    {}", e.summary));
    }
    if !e.source.is_empty() {
        s.push_str(&format!("\n    source: {}", e.source));
    }
    s
}

// ---------------------------------------------------------------------------------------------
// Index construction (used by `wj agent-index` and by the drift test)
// ---------------------------------------------------------------------------------------------

/// The index of `src`, in a fixed order (the same sources give the same index wherever they were read from).
pub fn index_of(mut src: IndexSources) -> Vec<DocEntry> {
    for files in [&mut src.std, &mut src.examples, &mut src.guides] {
        files.sort();
    }
    let mut out = Vec::new();
    stdlib_entries(&src.std, &mut out);
    builtin_entries(&src.builtins, &mut out);
    example_entries(&src.examples, &mut out);
    guide_entries(&src.guides, &mut out);
    error_entries(&mut out);
    out.sort_by(|a, b| {
        (a.kind.as_str(), a.module.as_str(), a.name.as_str(), a.signature.as_str())
            .cmp(&(b.kind.as_str(), b.module.as_str(), b.name.as_str(), b.signature.as_str()))
    });
    out
}

/// Top-level `fn` / `struct` / `enum` / `trait` declarations of std modules, with the `//` comment
/// block above them as the summary. Indented lines (method bodies) are skipped.
fn stdlib_entries(files: &[(String, String)], out: &mut Vec<DocEntry>) {
    for (f, text) in files {
        let module = f.trim_end_matches(".wj").replace('/', "::");
        let mut comment: Vec<String> = Vec::new();
        for line in text.lines() {
            let t = line.trim_end();
            if let Some(c) = t.strip_prefix("//") {
                comment.push(c.trim().to_string());
                continue;
            }
            let decl = t.strip_prefix("pub ").unwrap_or(t);
            let kw = ["fn ", "struct ", "enum ", "trait "].iter().find(|k| decl.starts_with(**k));
            if let (Some(kw), false) = (kw, line.starts_with(' ') || line.starts_with('\t')) {
                let sig = decl.trim_end_matches('{').trim().to_string();
                let rest = &decl[kw.len()..];
                let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                let summary = comment
                    .iter()
                    .filter(|c| !c.is_empty() && !c.starts_with("==="))
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(" ");
                out.push(DocEntry {
                    kind: "stdlib".into(),
                    name,
                    module: format!("std::{}", module),
                    signature: sig,
                    summary: summary.chars().take(160).collect(),
                    source: format!("std/{f}"),
                    tags: vec![kw.trim().to_string()],
                });
            }
            if !t.is_empty() {
                comment.clear();
            }
        }
    }
}

fn builtin_entries(text: &str, out: &mut Vec<DocEntry>) {
    for line in text.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.splitn(4, '|').map(|p| p.trim()).collect();
        if parts.len() < 4 {
            continue;
        }
        out.push(DocEntry {
            kind: "builtin".into(),
            name: parts[1].to_string(),
            module: parts[0].to_string(),
            signature: parts[2].to_string(),
            summary: parts[3].to_string(),
            source: "agent_index/builtins.txt".into(),
            tags: vec![parts[0].to_lowercase()],
        });
    }
}

fn example_entries(files: &[(String, String)], out: &mut Vec<DocEntry>) {
    for (file, src) in files {
        let h = super::verified::parse_header(file.trim_end_matches(".wj"), src);
        out.push(DocEntry {
            kind: "example".into(),
            name: h.name.clone(),
            module: String::new(),
            signature: String::new(),
            summary: format!("verified program; first output line: {}", h.expect.first().cloned().unwrap_or_default()),
            source: format!("examples/verified/{}.wj", h.name),
            tags: h.tags.clone(),
        });
    }
}

/// Every `## heading` of the agent docs becomes a searchable entry whose summary is the first prose line.
fn guide_entries(files: &[(String, String)], out: &mut Vec<DocEntry>) {
    for (f, text) in files {
        let lines: Vec<&str> = text.lines().collect();
        let mut in_fence = false;
        for (i, l) in lines.iter().enumerate() {
            if l.starts_with("```") {
                in_fence = !in_fence;
            }
            if in_fence {
                continue;
            }
            if let Some(h) = l.strip_prefix("## ") {
                let summary: String = lines[i + 1..]
                    .iter()
                    .take_while(|n| !n.starts_with("## "))
                    .find(|n| !n.trim().is_empty() && !n.starts_with("```"))
                    .map(|n| n.trim().to_string())
                    .unwrap_or_default();
                let body: Vec<&str> = lines[i + 1..].iter().take_while(|n| !n.starts_with("## ")).copied().collect();
                out.push(DocEntry {
                    kind: "guide".into(),
                    name: h.trim().to_string(),
                    module: f.trim_end_matches(".md").to_string(),
                    signature: String::new(),
                    summary: summary.chars().take(200).collect(),
                    source: format!("docs/agent/{f}"),
                    tags: section_keywords(&body),
                });
            }
        }
    }
}

const KEYWORD_STOP: &[&str] = &[
    "the", "and", "for", "with", "that", "this", "from", "you", "are", "not", "use", "can", "but", "will", "its", "into", "when", "then",
    "than", "have", "has", "was", "all", "any", "one", "two", "your", "they", "them", "which", "what", "where", "how", "each", "also",
    "same", "only", "more", "most", "such", "both", "does", "did", "see", "via", "may", "out", "off", "per", "new", "own", "let", "mut",
    "fn", "println", "expect", "windjammer", "wj",
];

/// The 20 most frequent identifier-like words of a guide section (prose and code), so a query such as `stdin` finds the section
/// that shows `fs::read_to_string("/dev/stdin")` even when the word is not in the heading or the first line.
pub(crate) fn section_keywords(body: &[&str]) -> Vec<String> {
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for line in body {
        for w in line.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
            let w = w.to_ascii_lowercase();
            if w.len() >= 3 && w.chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false) && !KEYWORD_STOP.contains(&w.as_str()) {
                *counts.entry(w).or_insert(0) += 1;
            }
        }
    }
    let mut v: Vec<(String, usize)> = counts.into_iter().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v.into_iter().take(20).map(|(w, _)| w).collect()
}

fn error_entries(out: &mut Vec<DocEntry>) {
    let registry = crate::error_codes::get_registry();
    for c in registry.all_codes() {
        out.push(DocEntry {
            kind: "error".into(),
            name: c.code.clone(),
            module: String::new(),
            signature: c.title.clone(),
            summary: c.explanation.chars().take(160).collect(),
            source: String::new(),
            tags: vec![],
        });
    }
}

/// `wj docs <query>`: print ranked results from the embedded index.
pub fn run_cli(query: &str, limit: usize, json: bool) -> Result<()> {
    let index = embedded_index();
    let hits = search(&index, query, limit);
    if json {
        crate::nprintln!(
            "{}",
            serde_json::to_string_pretty(&hits).unwrap_or_else(|_| "[]".into())
        );
    } else if hits.is_empty() {
        crate::nprintln!("no matches for `{query}`");
        let terms: Vec<&str> = query.split_whitespace().collect();
        if terms.len() > 1 {
            crate::nprintln!("all terms must match; results per term:");
            for t in &terms {
                crate::nprintln!(
                    "  `{t}`: {} entr(ies)",
                    search(&index, t, usize::MAX).len()
                );
            }
            crate::nprintln!("drop the term with 0 entries, or search one term at a time.");
        } else {
            crate::nprintln!("try a shorter or different term (names, module paths and error codes are searched), or `wj docs --json <term>`.");
        }
    } else {
        for h in hits {
            crate::nprintln!("{}", format_entry(h));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_binary_carries_every_index_source() {
        // Every source kind is compiled in (the comparison with the source tree is
        // verified_examples_test::manifest_and_docs_index_are_fresh, which reads the tree itself).
        let tree = embedded_index();
        assert!(tree.len() > 100, "the embedded sources are indexed");
        for kind in ["stdlib", "builtin", "example", "guide", "error"] {
            assert!(tree.iter().any(|e| e.kind == kind), "no {kind} entry");
        }
        // red: a binary missing one source (the agent guides) gives a different index
        let mut partial = IndexSources::embedded();
        partial.guides.clear();
        assert_ne!(
            index_of(partial),
            tree,
            "the comparison sees a missing source"
        );
    }

    /// Location-agnostic: `wj docs` answers the same in every directory, from any install location, so nothing outside
    /// the binary is read when it searches (the installed-binary smoke test checks the same behavior end to end).
    #[test]
    fn the_index_reads_nothing_at_run_time() {
        let src = include_str!("docs_search.rs");
        let code = &src[..src.find("#[cfg(test)]").unwrap()];
        let lookup = &code[code.find("pub fn embedded_index").unwrap()..];
        let lookup = &lookup[..lookup.find("\n}\n").unwrap()];
        for banned in [
            concat!("env!(", "\"CARGO_MANIFEST_DIR\")"),
            "current_dir",
            "current_exe",
        ] {
            assert!(
                !code.contains(banned),
                "docs_search locates files through `{banned}`"
            );
        }
        for banned in ["fs::", "from_dir"] {
            assert!(
                !lookup.contains(banned),
                "the embedded index reads files (`{banned}`)"
            );
        }
        assert!(lookup.contains("IndexSources::embedded()"));
    }

    #[test]
    fn section_keywords_surface_words_that_are_only_in_code_or_deep_in_the_section() {
        let body = ["Programs read input.", "", "```windjammer", "let t = fs::read_to_string(\"/dev/stdin\")", "```", "`stdin` is a device."];
        let kw = section_keywords(&body);
        assert!(kw.contains(&"stdin".to_string()), "{kw:?}");
        assert!(kw.contains(&"read_to_string".to_string()), "{kw:?}");
        assert!(!kw.contains(&"the".to_string()));
    }

    #[test]
    fn keywords_are_capped_and_deterministic() {
        let text: Vec<String> = (0..60).map(|i| format!("word{i:02}x")).collect();
        let body: Vec<&str> = text.iter().map(|s| s.as_str()).collect();
        let a = section_keywords(&body);
        assert_eq!(a.len(), 20);
        assert_eq!(a, section_keywords(&body));
    }

    #[test]
    fn a_term_only_present_in_a_section_body_finds_that_section() {
        let idx = vec![DocEntry {
            kind: "guide".into(),
            name: "Reading input and arguments".into(),
            module: "REF".into(),
            signature: String::new(),
            summary: "Programs that read standard input".into(),
            source: "docs/agent/REF.md".into(),
            tags: section_keywords(&["`fs::read_to_string(\"/dev/stdin\")`", "stdin stdin"]),
        }];
        assert_eq!(search(&idx, "stdin", 5).len(), 1);
        assert!(search(&idx, "zzzz", 5).is_empty());
    }
}
