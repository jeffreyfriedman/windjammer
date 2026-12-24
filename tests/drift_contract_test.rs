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

//! The interpreter's trust contract (docs/testing/INTERPRETER_CONTRACT.md): output equal to the compiled output
//! except for the ledgered divergences. This test keeps the ledger honest without running anything: it may not
//! grow past its ceiling, every line is well formed and carries a reason, and ids are unique. The drift gate
//! (scripts/wj/drift_gate.wj) is what compares behavior; this is the cheap tripwire that fails in the default
//! test run when someone adds a divergence without raising the ceiling in the same diff.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::collections::HashSet;
use std::fs;
use std::path::Path;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn ledger_lines(text: &str) -> Vec<&str> {
    text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).collect()
}

/// Does a ledger line say where its compiled build stops? `first=E0308@prog.rs:22:36` in the reason: the code and the place in
/// the generated Rust of the first rustc error, or `first=none` where the build succeeds and its output differs (the same
/// rule as `names_first_error` in scripts/wj/drift_ledger.wj).
fn names_first_error(signature: &str, reason: &str) -> bool {
    let failed = signature.trim().ends_with(" compiled=exit1:0:17");
    let Some(first) = reason.split_whitespace().find_map(|w| w.strip_prefix("first=")) else { return false };
    if first == "none" {
        return !failed;
    }
    let place = |p: &str| {
        let f: Vec<&str> = p.split(':').collect();
        f.len() == 3 && f[0].ends_with(".rs") && f[1..].iter().all(|n| n.parse::<u32>().is_ok())
    };
    let code = |c: &str| c.len() == 5 && c.starts_with('E') && c[1..].bytes().all(|b| b.is_ascii_digit());
    failed && first.split_once('@').is_some_and(|(c, p)| code(c) && place(p))
}

/// The streams that own known divergences (the same list as `OWNERS` in scripts/wj/drift_ledger.wj).
const OWNERS: &[&str] = &[
    "numeric-width",
    "codegen-refs",
    "codegen-types",
    "codegen-ownership",
    "runtime-surface",
    "parser-lexer",
    "language-decision",
    "gate-harness",
    "interp-literal-typing",
    "interp-check",
];

fn check_ledger(text: &str, ceiling: usize) -> Result<(), String> {
    let lines = ledger_lines(text);
    if lines.len() > ceiling {
        return Err(format!(
            "the divergence ledger has {} lines, above its ceiling of {ceiling} (tests/drift_corpus/ledger_ceiling.txt): a new divergence needs a finding in docs/drift/findings.md and a deliberate ceiling change",
            lines.len()
        ));
    }
    let mut seen = HashSet::new();
    for l in &lines {
        let f: Vec<&str> = l.split(" | ").collect();
        if f.len() != 4 || f.iter().any(|x| x.trim().is_empty()) {
            return Err(format!("ledger line without `id | signature | reason | owner: STREAM`: {l}"));
        }
        let owner = f[3].trim().strip_prefix("owner: ").unwrap_or("").trim();
        if !OWNERS.contains(&owner) {
            return Err(format!("ledger line without a known owner stream ({}): {l}", OWNERS.join(", ")));
        }
        if !f[1].starts_with("walker=") || !f[1].contains(" resolved=") || !f[1].contains(" compiled=") {
            return Err(format!("ledger signature is not `walker=A resolved=B compiled=C`: {l}"));
        }
        if !names_first_error(f[1], f[2]) {
            return Err(format!("ledger line without `first=CODE@FILE.rs:LINE:COL` in its reason (scripts/wj/drift_first.wj --record writes it): {l}"));
        }
        if !seen.insert(f[0].trim().to_string()) {
            return Err(format!("duplicate ledger id: {}", f[0]));
        }
    }
    Ok(())
}

#[test]
fn the_divergence_ledger_stays_within_its_ceiling() {
    let text = fs::read_to_string(root().join("tests/drift_corpus/known_divergences.txt")).unwrap();
    let ceiling: usize = fs::read_to_string(root().join("tests/drift_corpus/ledger_ceiling.txt")).unwrap().trim().parse().unwrap();
    if let Err(m) = check_ledger(&text, ceiling) {
        panic!("{m}");
    }
}

/// Self-test: the check notices each way a ledger can go wrong.
#[test]
fn the_ledger_check_notices_growth_and_malformed_lines() {
    let good = "# header\na | walker=x resolved=x compiled=y | why first=none | owner: codegen-types\nb | walker=x resolved=x compiled=y | why first=none | owner: numeric-width\n";
    assert!(check_ledger(good, 2).is_ok());
    assert!(check_ledger(good, 1).unwrap_err().contains("above its ceiling"), "growth must fail");
    assert!(check_ledger("a | walker=x resolved=x compiled=y | | owner: codegen-types\n", 5).is_err(), "missing reason");
    assert!(check_ledger("a | something else | why first=none | owner: codegen-types\n", 5).is_err(), "bad signature");
    assert!(check_ledger("a | walker=x resolved=x compiled=y | why first=none\n", 5).unwrap_err().contains("owner"), "no owner");
    assert!(check_ledger("a | walker=x resolved=x compiled=y | why first=none | owner: nobody\n", 5).unwrap_err().contains("known owner"), "unknown owner");
    let dup = "a | walker=x resolved=x compiled=y | why first=none | owner: codegen-types\na | walker=x resolved=x compiled=z | why first=none | owner: codegen-types\n";
    assert!(check_ledger(dup, 5).unwrap_err().contains("duplicate"));

    // the first rustc error: there, with its place, and only where the build fails
    let failed = |reason: &str| check_ledger(&format!("a | walker=x resolved=x compiled=exit1:0:17 | {reason} | owner: codegen-types\n"), 5);
    assert!(failed("why first=E0308@a.rs:3:4").is_ok());
    for reason in ["why", "why first=none", "why first=E0308", "why first=WJ0003@a.rs:3:4", "why first=E0308@a.wj:3:4", "why first=E0308@a.rs:3"] {
        assert!(failed(reason).unwrap_err().contains("first="), "{reason}");
    }
    assert!(check_ledger("a | walker=x resolved=x compiled=exit0:1:1 | why first=E0308@a.rs:3:4 | owner: codegen-types\n", 5).is_err(), "an error of a build that succeeds");
}

/// The contract document names the ledger and the gate it rests on.
#[test]
fn the_contract_points_at_the_ledger_and_the_gate() {
    let doc = fs::read_to_string(root().join("docs/testing/INTERPRETER_CONTRACT.md")).unwrap();
    for needle in ["tests/drift_corpus/known_divergences.txt", "scripts/wj/drift_gate.wj", "ledger_ceiling.txt"] {
        assert!(doc.contains(needle), "INTERPRETER_CONTRACT.md does not mention {needle}");
    }
}

/// Repros named by the drift findings (`docs/drift/*.md`), as `tests/drift_corpus/repros/x.wj`, `pilotN-repros/x.wj`
/// or in a findings table's first column (`| `x` | ...`), and every file of a `docs/drift/*-repros/` directory.
fn drift_repro_names(docs: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(docs) else { return out };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let from = p.file_name().unwrap().to_string_lossy().to_string();
        if p.is_dir() && from.ends_with("-repros") {
            for f in fs::read_dir(&p).unwrap().flatten() {
                let n = f.file_name().to_string_lossy().to_string();
                if let Some(stem) = n.strip_suffix(".wj") {
                    out.push((stem.to_string(), format!("docs/drift/{from}/")));
                }
            }
        } else if from.ends_with(".md") {
            let text = fs::read_to_string(&p).unwrap();
            for line in text.lines() {
                // a closed finding names a repro that has left the corpus on purpose
                if line.contains("**Closed**") || line.contains("**Fixed**") {
                    continue;
                }
                for marker in ["tests/drift_corpus/repros/", "-repros/"] {
                    let mut rest = line;
                    while let Some(i) = rest.find(marker) {
                        rest = &rest[i + marker.len()..];
                        let stem: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                        if !stem.is_empty() && rest[stem.len()..].starts_with(".wj") {
                            out.push((stem, from.clone()));
                        }
                    }
                }
                // a findings table row: `| `name` | ...` (the repro's name)
                if let Some(cell) = line.strip_prefix("| `") {
                    let stem: String = cell.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                    if !stem.is_empty() && cell[stem.len()..].starts_with("` |") && stem.contains('_') {
                        out.push((stem, from.clone()));
                    }
                }
            }
        }
    }
    out
}

/// Every repro the drift findings name runs in the drift corpus (`tests/drift_corpus/repros/`, or a value-position
/// program in `tests/engine_parity/`): a finding outside the corpus is a divergence no gate watches.
#[test]
fn every_drift_finding_repro_is_in_the_corpus() {
    // the corpus's programs: the repros, and the value-position programs it runs from tests/engine_parity
    let corpus = [root().join("tests/drift_corpus/repros"), root().join("tests/engine_parity")];
    let mut missing: Vec<String> = drift_repro_names(&root().join("docs/drift"))
        .into_iter()
        .filter(|(stem, _)| !corpus.iter().any(|d| d.join(format!("{stem}.wj")).is_file()))
        .map(|(stem, from)| format!("{stem} (named in {from})"))
        .collect();
    missing.sort();
    missing.dedup();
    assert!(missing.is_empty(), "drift repros outside tests/drift_corpus/repros: copy each in (and record or ledger it):\n{}", missing.join("\n"));
}

/// Self-test: the scan finds each way a finding names a repro, and skips closed findings.
#[test]
fn the_repro_scan_reads_paths_tables_and_repro_dirs() {
    let _scr = Scratch::new("drift-scan");
    let dir = _scr.path().to_path_buf();
    fs::create_dir_all(dir.join("pilot9-repros")).unwrap();
    fs::write(dir.join("pilot9-repros/in_dir.wj"), "").unwrap();
    fs::write(
        dir.join("f.md"),
        "see tests/drift_corpus/repros/by_path.wj\n| `table_row` | x |\n| `closed_one` | **Closed** |\n| `kind` | not a repro (no underscore) |\n",
    )
    .unwrap();
    let mut names: Vec<String> = drift_repro_names(&dir).into_iter().map(|(s, _)| s).collect();
    names.sort();
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(names, ["by_path", "in_dir", "table_row"]);
}

/// The owner list here is the one `scripts/wj/drift_ledger.wj` enforces (a stream added to one and not the other made this
/// file stop compiling once, and could otherwise let the two disagree silently).
#[test]
fn owner_streams_match_the_ledger_script() {
    let script = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/wj/drift_ledger.wj")).unwrap();
    let line = script.lines().find(|l| l.starts_with("const OWNERS: string = ")).expect("OWNERS in drift_ledger.wj");
    let listed: Vec<&str> = line.trim_start_matches("const OWNERS: string = ").trim_matches('"').split_whitespace().collect();
    assert_eq!(listed, OWNERS.to_vec());
}
