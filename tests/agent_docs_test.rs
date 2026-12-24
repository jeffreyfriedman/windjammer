#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "interpreter_tests",
))]

//! Agent docs cannot rot: every fenced code block under `docs/agent/` is extracted and executed.
//!
//! * ```` ```windjammer ````       a program: `wj run --interpret`, stdout must equal its `// expect:` lines
//! * ```` ```windjammer,test ````  a test file: `wj test --interpret` must pass
//! * ```` ```windjammer,bad ````   a "what not to write" block: `wj check --json` must report a diagnostic
//! * ```` ```windjammer,parse ```` a fragment: wrapped in `fn main() { .. }` and only parsed (`wj check`)
//!
//! The info string is a comma-separated annotation list shared with docs-truth (`tools/docs_truth/fences.rs`),
//! so `windjammer,should_fail,bad` is a `bad` block here: the kind is the first annotation this file knows.
//!
//! Also: the main context pack stays within its token budget, the `wj docs` CLI answers real queries
//! from the embedded index, and the agent-tool instruction files agree with the CLI.

#[path = "common/rel_key.rs"]
mod rel_key;
use rel_key::rel_key;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn docs_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/agent")
}

#[derive(Debug)]
struct Block {
    file: String,
    line: usize,
    kind: String,
    code: String,
}

fn md_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                md_files(&p, out);
            } else if p.extension().and_then(|x| x.to_str()) == Some("md") || p.extension().and_then(|x| x.to_str()) == Some("mdc") {
                out.push(p);
            }
        }
    }
}

fn extract(text: &str, file: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut cur: Option<(String, usize, Vec<&str>)> = None;
    for (i, l) in text.lines().enumerate() {
        if let Some(rest) = l.strip_prefix("```") {
            match cur.take() {
                Some((kind, line, code)) => {
                    if kind == "windjammer" || kind.starts_with("windjammer,") || kind == "wj" || kind.starts_with("wj,") {
                        blocks.push(Block { file: file.to_string(), line, kind, code: code.join("\n") + "\n" });
                    }
                }
                None => cur = Some((rest.trim().to_string(), i + 1, Vec::new())),
            }
        } else if let Some((_, _, code)) = cur.as_mut() {
            code.push(l);
        }
    }
    blocks
}

/// The pilot-8 candidate sheets (`bench/agent-dx/packs/pilot8/`): their idiom block is code an agent copies, so it runs here too.
fn pilot8_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("bench/agent-dx/packs/pilot8")
}

fn all_blocks() -> Vec<Block> {
    let mut files = Vec::new();
    md_files(&docs_dir(), &mut files);
    md_files(&pilot8_dir(), &mut files);
    files.sort();
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    files
        .iter()
        .flat_map(|f| extract(&fs::read_to_string(f).unwrap(), &rel_key(f.strip_prefix(root).unwrap())))
        .collect()
}

fn expect_lines(code: &str) -> Vec<String> {
    code.lines()
        .filter_map(|l| l.strip_prefix("// expect:").map(|r| r.strip_prefix(' ').unwrap_or(r).to_string()))
        .collect()
}

fn check_block(b: &Block) -> Option<String> {
    let d = TempDir::new().unwrap();
    let who = format!("{}:{}", b.file, b.line);
    match b.kind.split(',').skip(1).find(|a| matches!(*a, "bad" | "parse" | "test")).unwrap_or("run") {
        "bad" => {
            let f = d.path().join("bad.wj");
            fs::write(&f, &b.code).unwrap();
            let o = Command::new(WJ).args(["check", "--json"]).arg(&f).output().unwrap();
            let v: serde_json::Value = match serde_json::from_slice(&o.stdout) {
                Ok(v) => v,
                Err(e) => return Some(format!("{}: check printed invalid JSON: {}", who, e)),
            };
            if v["diagnostics"].as_array().map(|a| a.is_empty()).unwrap_or(true) {
                return Some(format!("{}: a `bad` block produced no diagnostic: {}", who, v));
            }
            None
        }
        "parse" => {
            let f = d.path().join("frag.wj");
            fs::write(&f, format!("fn main() {{\n{}}}\n", b.code)).unwrap();
            let o = Command::new(WJ).args(["check", "--json"]).arg(&f).output().unwrap();
            let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap_or_default();
            if v["success"] != true {
                return Some(format!("{}: fragment does not check: {}", who, v));
            }
            None
        }
        "test" => {
            let f = d.path().join("doc_test.wj");
            fs::write(&f, &b.code).unwrap();
            let o = Command::new(WJ).args(["test", "--interpret"]).arg(&f).output().unwrap();
            if o.status.success() {
                None
            } else {
                Some(format!("{}: tests failed:\n{}", who, String::from_utf8_lossy(&o.stdout)))
            }
        }
        _ => {
            let f = d.path().join("doc.wj");
            fs::write(&f, &b.code).unwrap();
            let want = expect_lines(&b.code);
            if want.is_empty() {
                return Some(format!("{}: program block has no `// expect:` line", who));
            }
            let o = Command::new(WJ).args(["run", "--interpret"]).arg(&f).output().unwrap();
            let got: Vec<String> = String::from_utf8_lossy(&o.stdout).lines().map(String::from).collect();
            if got != want || !o.status.success() {
                Some(format!("{}: expected {:?}, got {:?} ({})", who, want, got, String::from_utf8_lossy(&o.stderr).lines().next().unwrap_or("")))
            } else {
                None
            }
        }
    }
}

#[test]
fn every_code_block_in_agent_docs_is_checked() {
    let blocks = all_blocks();
    assert!(blocks.len() >= 25, "expected many checked blocks, found {}", blocks.len());
    assert!(blocks.iter().any(|b| b.kind.ends_with(",bad")), "the guide must show what NOT to write");
    assert!(blocks.iter().any(|b| b.kind.ends_with(",test")), "the guide must show a test");
    let failures: Vec<String> = blocks.iter().filter_map(check_block).collect();
    assert!(failures.is_empty(), "{} of {} blocks failed:\n{}", failures.len(), blocks.len(), failures.join("\n"));
}

#[test]
fn doc_block_checker_detects_a_wrong_expectation() {
    let wrong = Block {
        file: "synthetic".into(),
        line: 1,
        kind: "windjammer".into(),
        code: "// expect: 4\nfn main() { println(\"${2 + 3}\") }\n".into(),
    };
    assert!(check_block(&wrong).is_some(), "a block whose expect line is wrong must fail");
    let clean_bad = Block {
        file: "synthetic".into(),
        line: 1,
        kind: "windjammer,bad".into(),
        code: "fn main() { println(\"ok\") }\n".into(),
    };
    assert!(check_block(&clean_bad).is_some(), "a `bad` block that is actually fine must fail");
}

/// The default agent sheet is a ratchet: lower this number when the sheet shrinks, never raise it without a measurement
/// (bench/agent-dx pilot 3: a 1.5 KB sheet matched the 15 KB pack at a third fewer input tokens).
const SHEET_BUDGET_BYTES: usize = 2_048;
/// The full reference behind the sheet (searchable with `wj docs`): about 6k tokens at 3.2 chars/token.
const REFERENCE_BUDGET_BYTES: usize = 19_200;

#[test]
fn default_sheet_fits_its_ratchet_and_points_at_the_tools() {
    let text = fs::read_to_string(docs_dir().join("WINDJAMMER_FOR_AGENTS.md")).unwrap();
    assert!(text.len() <= SHEET_BUDGET_BYTES, "WINDJAMMER_FOR_AGENTS.md is {} bytes; ratchet is {}", text.len(), SHEET_BUDGET_BYTES);
    for needle in ["wj docs", "wj explain", "wj build", "wj check", "wj run --interpret", "wj run --compiled", "must succeed", "as int", "/dev/stdin", "${x:?}", "one command, `wj run --verify FILE`", "wj verify: OK"] {
        assert!(text.contains(needle), "default sheet must mention `{}`", needle);
    }
    assert!(!extract(&text, "sheet").is_empty(), "the sheet carries an executed example");
}

/// Shrink-only token budgets of the pilot-8 candidate sheets (bytes; 3.2 bytes per token). The pilot-7 sheets they extend are
/// 1683 (U) and 1955 (V3) bytes; the idiom block (split+collect, exit status, trait objects, recursive enums, owned
/// text, mutating through `self`) replaces the sheet's old example and adds 905 bytes (about 283 tokens), and the output line (agent mode: stderr included, `exit status: N`) 157 more (about 49). Lower these
/// when the block shrinks; raise one only with a measurement (PILOT8_SHEET_AB.md).
const PILOT8_BUDGET_BYTES: [(&str, usize); 3] = [("sheet_u8.md", 3_700), ("sheet_u8s.md", 3_740), ("sheet_v4.md", 4_130)];

#[test]
fn pilot8_sheets_are_executed_budgeted_and_state_the_verify_rule() {
    let all = all_blocks();
    for (name, budget) in PILOT8_BUDGET_BYTES {
        let text = fs::read_to_string(pilot8_dir().join(name)).unwrap();
        assert!(text.len() <= budget, "{name} is {} bytes; ratchet is {budget}", text.len());
        assert!(all.iter().any(|b| b.file.ends_with(name) && b.kind == "windjammer"), "{name} carries an executed idiom block");
        for needle in ["Box<E>", "Box<dyn Sh>", "process::exit", ".collect()", ".to_string()", "let mut", "exit status: N", "no redirects, no chains", "--stdin-file", "space followed by `=`"] {
            assert!(text.contains(needle), "{name} must show `{needle}`");
        }
        assert!(!text.contains("until it exits 0"), "{name}: `--verify` exits 0 for a program that exits 1 on purpose, so \"until it exits 0\" is wrong");
    }
    let v4 = fs::read_to_string(pilot8_dir().join("sheet_v4.md")).unwrap();
    assert!(v4.contains("wj verify: OK") && v4.contains("exits 0 when both runs agree"), "the verify sheet names the OK line");
    // the sharper opening is the only difference between U8 and U8s
    let (u8a, u8s) = (fs::read_to_string(pilot8_dir().join("sheet_u8.md")).unwrap(), fs::read_to_string(pilot8_dir().join("sheet_u8s.md")).unwrap());
    let rest = |t: &str| t.lines().skip(3).collect::<Vec<_>>().join("\n");
    assert_eq!(rest(&u8a), rest(&u8s), "U8 and U8s differ only in the opening paragraph");
}

/// Shell shapes an agent harness refuses (`Bash(wj run:*)` allow-lists match one plain command): none may appear in an
/// example command of any agent sheet, so the sheets never teach them. The one sentence that names them to forbid them
/// is the line that starts with "One command, no redirects".
const DENIED_SHAPES: [&str; 12] = ["2>&1", "&&", "||", "$?", "${PIPESTATUS", " | ", "; ", " > ", " < ", "$(", "<<", "./build"];

fn denied_shape_in(text: &str) -> Option<String> {
    for l in text.lines().filter(|l| !l.contains("no redirects, no chains") && !l.starts_with("- Input:")) {
        // examples: shell-looking inline code and shell fences (the program fences are Windjammer, where `||` and `&&` are operators)
        let mut rest = l;
        while let Some(i) = rest.find('`') {
            let Some(j) = rest[i + 1..].find('`') else { break };
            let code = &rest[i + 1..i + 1 + j];
            if code.starts_with("wj ") || code.starts_with("printf ") || code.starts_with("./") {
                if let Some(s) = DENIED_SHAPES.iter().find(|s| code.contains(**s)) {
                    return Some(format!("`{code}` contains {s}"));
                }
                // the Bash safety check refuses a space followed by `=` and a non-space, quoted or not (measured, pilot 8)
                let b = code.as_bytes();
                if b.windows(3).any(|w| w[0] == b' ' && w[1] == b'=' && !w[2].is_ascii_whitespace()) {
                    return Some(format!("`{code}` has a space followed by `=`"));
                }
            }
            rest = &rest[i + j + 2..];
        }
    }
    None
}

#[test]
fn agent_sheets_teach_no_denied_shell_shape() {
    let mut files = vec![docs_dir().join("WINDJAMMER_FOR_AGENTS.md")];
    for (name, _) in PILOT8_BUDGET_BYTES {
        files.push(pilot8_dir().join(name));
    }
    files.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("bench/agent-dx/packs/pilot7/sheet_u.md"));
    for f in files {
        let t = fs::read_to_string(&f).unwrap();
        assert_eq!(denied_shape_in(&t), None, "{}", f.display());
    }
    // the detector is not vacuous
    assert!(denied_shape_in("- run `wj run --verify m.wj 2>&1 | head`").is_some());
    assert!(denied_shape_in("- run `wj build m.wj && ./m`").is_some());
    assert!(denied_shape_in("- run `wj run --verify m.wj`").is_none());
    assert!(denied_shape_in("- run `wj run --verify --stdin-file in.txt m.wj`").is_none());
    assert!(denied_shape_in("- then `./build/main`").is_some());
    assert!(denied_shape_in("- `printf 'set A2 =A1*3' > in.txt`").is_some(), "space then = then non-space");
    assert!(denied_shape_in("- `wj run --verify m.wj 'a =SUM(b)'`").is_some());
    assert!(denied_shape_in("- `wj run m.wj 'A2=A1*3'`").is_none(), "no space before =");
    assert!(denied_shape_in("- `wj run m.wj 'x = y'`").is_none(), "a space after = is allowed");
    assert!(denied_shape_in("- `printf 'a' | wj run m.wj`").is_some());
}

#[test]
fn default_sheet_has_no_benchmark_task_hints() {
    // Guardrail from docs/design/agent-preference.md: the sheet teaches the language, never the benchmark.
    let sheet = fs::read_to_string(docs_dir().join("WINDJAMMER_FOR_AGENTS.md")).unwrap().to_lowercase();
    let reference = fs::read_to_string(docs_dir().join("WINDJAMMER_REFERENCE.md")).unwrap().to_lowercase();
    let tasks = Path::new(env!("CARGO_MANIFEST_DIR")).join("bench/agent-dx/tasks");
    for e in fs::read_dir(tasks).unwrap().flatten() {
        let id = e.file_name().to_string_lossy().to_lowercase();
        let meta = fs::read_to_string(e.path().join("task.json")).unwrap_or_default();
        let title = meta.split("\"title\"").nth(1).and_then(|t| t.split('"').nth(1)).unwrap_or("").to_lowercase();
        for (name, doc) in [("sheet", &sheet), ("reference", &reference)] {
            assert!(!doc.contains(&id), "{} mentions benchmark task id {}", name, id);
            assert!(title.len() < 8 || !doc.contains(&title), "{} mentions benchmark task title `{}`", name, title);
        }
    }
}

#[test]
fn full_reference_keeps_its_budget_and_core_material() {
    let text = fs::read_to_string(docs_dir().join("WINDJAMMER_REFERENCE.md")).unwrap();
    assert!(text.len() <= REFERENCE_BUDGET_BYTES, "WINDJAMMER_REFERENCE.md is {} bytes; budget is {}", text.len(), REFERENCE_BUDGET_BYTES);
    for needle in ["wj check --json", "wj run --interpret", "wj test --interpret", "wj build", "ADR-0014", "ADR-0015"] {
        assert!(text.contains(needle), "reference must mention `{}`", needle);
    }
}

#[test]
fn cheat_sheets_exist_and_are_checked() {
    for name in ["cheatsheet_from_rust.md", "cheatsheet_from_python.md", "cheatsheet_from_go.md", "cheatsheet_from_typescript.md"] {
        let text = fs::read_to_string(docs_dir().join(name)).unwrap_or_else(|_| panic!("missing {}", name));
        let n = extract(&text, name).len();
        assert!(n >= 4, "{} needs >= 4 checked examples, has {}", name, n);
        assert!(text.contains("| "), "{} must contain mapping tables", name);
    }
}

#[test]
fn wj_docs_answers_queries_offline() {
    let run = |q: &[&str]| {
        let mut args = vec!["docs"];
        args.extend_from_slice(q);
        let o = Command::new(WJ).args(&args).output().unwrap();
        assert!(o.status.success());
        String::from_utf8_lossy(&o.stdout).to_string()
    };
    assert!(run(&["hashmap", "entry"]).contains("entry"), "HashMap entry must be findable");
    assert!(run(&["sort_by_key"]).contains("sort_by_key"));
    assert!(run(&["pipe"]).to_lowercase().contains("pipe"));
    assert!(run(&["unwrap"]).contains("unwrap_or"), "agents searching unwrap must be pointed at alternatives");
    assert!(run(&["compiled", "path", "gaps"]).contains("WINDJAMMER_REFERENCE"), "the full reference must stay reachable through `wj docs`");
    assert!(run(&["zzzz-no-such-thing"]).contains("no matches"));
    let json = run(&["--json", "fold"]);
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert!(v.as_array().map(|a| !a.is_empty()).unwrap_or(false));
}

#[test]
fn wj_check_json_reports_diagnostics_with_spans() {
    let d = TempDir::new().unwrap();
    let f = d.path().join("lint.wj");
    fs::write(&f, "fn main() {\n    let v = [1, 2]\n    let n = v.iter().count()\n    println(\"${n}\")\n}\n").unwrap();
    let o = Command::new(WJ).args(["check", "--json"]).arg(&f).output().unwrap();
    assert_eq!(o.status.code(), Some(1), "an error diagnostic must exit 1");
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["success"], false);
    let diag = &v["diagnostics"][0];
    assert_eq!(diag["code"], "W0003");
    assert_eq!(diag["primary_span"]["line_start"], 3);
    assert!(diag["help"][0].as_str().unwrap().contains("iter"));

    let ok = d.path().join("ok.wj");
    fs::write(&ok, "fn main() {\n    println(\"hi\")\n}\n").unwrap();
    let o = Command::new(WJ).args(["check", "--json"]).arg(&ok).output().unwrap();
    assert!(o.status.success());
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["success"], true);
    assert_eq!(v["diagnostics"].as_array().unwrap().len(), 0);

    let bad = d.path().join("bad.wj");
    fs::write(&bad, "fn main() { let x = }\n").unwrap();
    let o = Command::new(WJ).args(["check", "--json"]).arg(&bad).output().unwrap();
    assert_eq!(o.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["diagnostics"][0]["code"], "WJ0011", "syntax errors are WJ0011 (docs/diagnostics-schema.json)");
}

#[test]
fn skill_and_templates_describe_the_real_loop() {
    let skill = fs::read_to_string(docs_dir().join("claude-skill/SKILL.md")).expect("SKILL.md");
    assert!(skill.starts_with("---\nname: windjammer"), "SKILL.md needs YAML frontmatter with a name");
    for cmd in ["wj check --json", "wj run --interpret", "wj test --interpret", "wj build", "wj docs"] {
        assert!(skill.contains(cmd), "SKILL.md must describe `{}`", cmd);
    }
    for f in ["templates/AGENTS.md", "templates/cursor-windjammer.mdc", "templates/GENERIC_AGENT_INSTRUCTIONS.md"] {
        let t = fs::read_to_string(docs_dir().join(f)).unwrap_or_else(|_| panic!("missing {}", f));
        assert!(t.contains("wj check --json") && t.contains("wj run --interpret"), "{} must state the loop", f);
        assert!(!t.to_lowercase().contains(concat!("co-", "authored-by")), "{} must not embed vendor attribution", f);
    }
}
