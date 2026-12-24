//! Platform-cfg gate (docs/design/platform-boundary.md): shared code never branches on the OS inside a function
//! body. The classifier is `tests/common/platform_cfg.rs` (a `syn` walk over real AST nodes, not line text).
//!
//! Three checks run on the real tree:
//! 1. every class (b)/(c) site is in `scripts/ci/platform-cfg-baseline.txt` and every baseline line is still a site;
//! 2. the baseline is no longer than the merge base's (a baseline bump in the same PR, or a swap, is caught);
//! 3. the must-fail fixtures below: planted cases the gate has to turn red.
//!
//! To lower the baseline after removing a site: `scripts/update-platform-cfg-baseline.sh`.

#[path = "common/platform_cfg.rs"]
mod platform_cfg;

use platform_cfg::*;
#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// Branches the merge base is looked up on, in order (bump with the release train). `WJ_PLATFORM_CFG_BASE` overrides.
/// scripts/ci/platform-cfg-merge-base.sh names the first one too; `the_ci_step_names_the_same_base_branch` keeps them equal.
const BASE_BRANCHES: [&str; 2] = ["next/v0.50.0", "main"];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// `git -C dir args`: stdout, or the failure (spawn error, or non-zero exit with its stderr).
fn git_in(dir: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().map_err(|e| format!("git {args:?}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(format!("git {args:?} exited {:?}: {}", out.status.code(), String::from_utf8_lossy(&out.stderr).trim()))
    }
}

#[derive(Debug)]
enum Base {
    /// The baseline file at the merge base.
    Found(Vec<String>),
    /// The merge base exists and the baseline path is ABSENT there: this change introduces the gate, or the base is stale.
    /// `added_by_change`: a commit in `mb..HEAD` adds the baseline file.
    Introduced { added_by_change: bool },
    /// No merge base could be computed (not a git checkout, shallow clone, base branch not fetched).
    Unavailable(String),
    /// git itself failed while reading the merge base's tree. Never "no baseline": the gate fails closed.
    GitError(String),
}

fn base_ref_in(dir: &Path, forced: Option<&str>) -> Option<String> {
    if let Some(r) = forced.filter(|r| !r.is_empty()) {
        return Some(r.to_string());
    }
    let remotes = git_in(dir, &["remote"]).unwrap_or_default();
    for b in BASE_BRANCHES {
        for r in remotes.lines() {
            let cand = format!("refs/remotes/{r}/{b}");
            if git_in(dir, &["rev-parse", "--verify", "-q", &format!("{cand}^{{commit}}")]).is_ok() {
                return Some(cand);
            }
        }
        let local = format!("refs/heads/{b}");
        if git_in(dir, &["rev-parse", "--verify", "-q", &format!("{local}^{{commit}}")]).is_ok() {
            return Some(local);
        }
    }
    None
}

fn merge_base_baseline_in(dir: &Path, forced: Option<&str>) -> Base {
    let Some(r) = base_ref_in(dir, forced) else { return Base::Unavailable(format!("none of {BASE_BRANCHES:?} (or WJ_PLATFORM_CFG_BASE) resolves")) };
    let mb = match git_in(dir, &["merge-base", "HEAD", &r]) {
        Ok(mb) if !mb.is_empty() => mb,
        _ => return Base::Unavailable(format!("no merge base of HEAD and {r} (shallow clone?)")),
    };
    // absent (ls-tree succeeds and lists nothing) is not the same as a git error (ls-tree or show fails)
    match git_in(dir, &["ls-tree", "--name-only", &mb, "--", BASELINE_PATH]) {
        Err(e) => return Base::GitError(e),
        Ok(listed) if listed.is_empty() => {
            return match git_in(dir, &["log", "--format=%H", "--diff-filter=A", &format!("{mb}..HEAD"), "--", BASELINE_PATH]) {
                Ok(adders) => Base::Introduced { added_by_change: !adders.is_empty() },
                Err(e) => Base::GitError(e),
            };
        }
        Ok(_) => {}
    }
    match git_in(dir, &["show", &format!("{mb}:{BASELINE_PATH}")]) {
        Ok(text) => Base::Found(parse_baseline(&text)),
        Err(e) => Base::GitError(e),
    }
}

fn merge_base_baseline() -> Base {
    merge_base_baseline_in(&root(), std::env::var("WJ_PLATFORM_CFG_BASE").ok().as_deref())
}

/// How strict the merge-base comparison is.
#[derive(Clone, Copy, Debug)]
struct Policy {
    /// `WJ_REQUIRE_MERGE_BASE`: an unavailable base is an error rather than a note, and a base without a baseline is a
    /// failure unless `allow_introduce` is set AND this change adds the baseline file.
    require: bool,
    /// `WJ_PLATFORM_CFG_ALLOW_INTRODUCE=1`: the explicit opt-in that this change introduces the gate. `ci.sh submit` sets
    /// it only while no base branch carries the baseline file; once the gate is on the base, a base without the file is
    /// stale by definition and the check is red.
    allow_introduce: bool,
}

fn policy_from_env() -> Policy {
    Policy {
        require: std::env::var("WJ_REQUIRE_MERGE_BASE").is_ok(),
        allow_introduce: std::env::var("WJ_PLATFORM_CFG_ALLOW_INTRODUCE").as_deref() == Ok("1"),
    }
}

/// What the merge-base comparison says: `Ok(problems)` (empty when green) or `Err(why it cannot decide)`.
/// A git error is always an error.
fn merge_base_verdict(base: Base, policy: Policy, measured: &[Site], baseline: &[String]) -> Result<Vec<String>, String> {
    match base {
        Base::Found(at_base) => Ok(problems(measured, baseline, Some(&at_base))),
        Base::Introduced { added_by_change } if policy.require => {
            if !added_by_change {
                Err("WJ_REQUIRE_MERGE_BASE is set and the merge base has no baseline, but no commit in merge-base..HEAD adds it: \
                     the base is stale or wrong, so nothing would be compared"
                    .to_string())
            } else if !policy.allow_introduce {
                Err("WJ_REQUIRE_MERGE_BASE is set and the merge base has no baseline: only the change that introduces the gate \
                     may pass this, with WJ_PLATFORM_CFG_ALLOW_INTRODUCE=1 (ci.sh submit sets it only while no base branch carries \
                     the baseline); otherwise the base is stale"
                    .to_string())
            } else {
                eprintln!("platform-cfg-gate: this change introduces the baseline (opted in); nothing to compare");
                Ok(Vec::new())
            }
        }
        Base::Introduced { .. } => {
            eprintln!("platform-cfg-gate: the merge base has no baseline yet (this change introduces it?); nothing to compare");
            Ok(Vec::new())
        }
        Base::Unavailable(why) if policy.require => Err(format!("WJ_REQUIRE_MERGE_BASE is set but the merge-base check cannot run: {why}")),
        Base::Unavailable(why) => {
            eprintln!("platform-cfg-gate: NOT CHECKED against the merge base: {why}");
            Ok(Vec::new())
        }
        Base::GitError(e) => Err(format!("git failed while reading the merge base's baseline (the gate fails closed): {e}")),
    }
}

fn real_sites() -> &'static Vec<Site> {
    static SITES: OnceLock<Vec<Site>> = OnceLock::new();
    SITES.get_or_init(|| scan_tree(&root()).unwrap_or_else(|errs| panic!("files the gate cannot read:\n{}", errs.join("\n"))))
}

fn real_baseline() -> Vec<String> {
    load_baseline(&root()).expect("the baseline file must exist (the gate fails closed)")
}

// ---------------------------------------------------------------------------------------------
// the real tree
// ---------------------------------------------------------------------------------------------

#[test]
fn every_os_branch_in_shared_code_is_in_the_baseline_and_the_baseline_is_tight() {
    let p = problems(real_sites(), &real_baseline(), None);
    assert!(
        p.is_empty(),
        "OS branches in shared code (docs/design/platform-boundary.md). Move each behind a whole-item fn in a platform module; \
         never add a line to the baseline.\n{}",
        p.join("\n")
    );
}

#[test]
fn the_baseline_is_not_longer_than_the_merge_bases() {
    match merge_base_verdict(merge_base_baseline(), policy_from_env(), real_sites(), &real_baseline()) {
        Ok(p) => assert!(p.is_empty(), "{}", p.join("\n")),
        Err(why) => panic!("{why}"),
    }
}

/// Lowers the baseline to the measured sites; refuses when a site is new. Run via scripts/update-platform-cfg-baseline.sh.
#[test]
#[ignore = "writes scripts/ci/platform-cfg-baseline.txt; run via scripts/update-platform-cfg-baseline.sh"]
fn update_platform_cfg_baseline() {
    let measured: Vec<String> = real_sites().iter().map(Site::key).collect();
    let new = multiset_minus(&measured, &real_baseline());
    assert!(new.is_empty(), "a new OS branch cannot be added to the baseline; move it behind platform:: instead:\n{}", new.join("\n"));
    let mut keys = measured;
    keys.sort();
    std::fs::write(root().join(BASELINE_PATH), render_baseline(&keys)).unwrap();
}

/// Creates the baseline from the measured sites. Only for introducing the gate; the merge-base check refuses growth.
#[test]
#[ignore = "writes scripts/ci/platform-cfg-baseline.txt from scratch; introducing the gate only"]
fn bootstrap_platform_cfg_baseline() {
    let mut keys: Vec<String> = real_sites().iter().map(Site::key).collect();
    keys.sort();
    std::fs::write(root().join(BASELINE_PATH), render_baseline(&keys)).unwrap();
}

#[test]
fn a_missing_baseline_fails_closed() {
    let empty = Scratch::new("platform-cfg-nobaseline");
    let r = load_baseline(&empty);
    assert!(r.is_err(), "a deleted baseline must be an error, not an empty baseline");
}

// ---------------------------------------------------------------------------------------------
// must-fail fixtures: each plants one OS branch the gate has to turn red
// ---------------------------------------------------------------------------------------------

/// A planted source at a path. `expect` is the kind of site the classifier must find in it.
struct Plant {
    name: &'static str,
    path: &'static str,
    src: &'static str,
    expect: char,
}

const SHARED: &str = "src/cli/silenced.rs";

const PLANTS: [Plant; 17] = [
    Plant { name: "1 cfg(target_os) statement", path: SHARED, expect: 'b', src: "fn f() {\n    #[cfg(target_os = \"linux\")]\n    let _p = 1;\n}\n" },
    Plant { name: "2 same-line cfg statement", path: SHARED, expect: 'b', src: "fn f() {\n    #[cfg(target_os = \"linux\")] let _p = 1;\n}\n" },
    Plant { name: "3 cfg unsafe block", path: SHARED, expect: 'b', src: "fn f() {\n    #[cfg(target_os = \"linux\")]\n    unsafe { g() };\n}\nunsafe fn g() {}\n" },
    Plant {
        name: "4 multi-line any(...)",
        path: SHARED,
        expect: 'b',
        src: "fn f() {\n    #[cfg(any(\n        target_os = \"linux\",\n        feature = \"x\",\n    ))]\n    let _p = 1;\n}\n",
    },
    Plant { name: "5 target_vendor statement", path: SHARED, expect: 'b', src: "fn f() {\n    #[cfg(target_vendor = \"apple\")]\n    let _p = 1;\n}\n" },
    Plant { name: "6 use inside a fn body", path: SHARED, expect: 'b', src: "fn f() {\n    #[cfg(unix)]\n    use std::os::unix::fs::PermissionsExt;\n}\n" },
    Plant { name: "7 call that starts with pub", path: SHARED, expect: 'b', src: "fn f() {\n    #[cfg(windows)]\n    publish_hook();\n}\nfn publish_hook() {}\n" },
    Plant { name: "8 cfg!(target_family)", path: SHARED, expect: 'c', src: "fn f() -> bool {\n    cfg!(target_family = \"wasm\")\n}\n" },
    Plant {
        name: "9 cfg(test) use at the top of the file, then a planted statement",
        path: SHARED,
        expect: 'b',
        src: "#[cfg(test)]\nuse std::fmt;\nfn f() {\n    #[cfg(target_os = \"macos\")]\n    let _p = 1;\n}\n",
    },
    Plant { name: "10 a new platform.rs outside the declared platform modules", path: "src/cli/x/platform.rs", expect: 'b', src: "fn f() {\n    #[cfg(unix)]\n    let _p = 1;\n}\n" },
    Plant { name: "11 cfg(target_arch = wasm32) statement", path: SHARED, expect: 'b', src: "fn f() {\n    #[cfg(target_arch = \"wasm32\")]\n    let _p = 1;\n}\n" },
    Plant { name: "12 cfg!(target_arch = wasm32)", path: SHARED, expect: 'c', src: "fn f() -> bool {\n    cfg!(target_arch = \"wasm32\")\n}\n" },
    Plant { name: "13 cfg_attr lint on a let (the per-OS lint shape)", path: SHARED, expect: 'b', src: "fn f() {\n    #[cfg_attr(windows, allow(unused_mut))]\n    let mut _p = 1;\n}\n" },
    Plant { name: "14 cfg_attr carrying a cfg", path: SHARED, expect: 'b', src: "fn f() {\n    #[cfg_attr(unix, cfg(feature = \"x\"))]\n    let _p = 1;\n}\n" },
    Plant { name: "15 cfg inside a cfg_attr whose first argument is not a platform", path: SHARED, expect: 'b', src: "fn f() {\n    #[cfg_attr(feature = \"x\", cfg(windows))]\n    let _p = 1;\n}\n" },
    Plant { name: "16 root build.rs (a build script tests the HOST)", path: "build.rs", expect: 'b', src: "fn main() {\n    #[cfg(windows)]\n    let _p = 1;\n}\n" },
    Plant {
        name: "17 caps_core/fdio.rs is not a platform module",
        path: "crates/windjammer-runtime/src/caps_core/fdio.rs",
        expect: 'b',
        src: "fn f() {\n    #[cfg(target_os = \"linux\")]\n    let _p = 1;\n}\n",
    },
];

fn planted(p: &Plant) -> Vec<Site> {
    counted_sites(p.path, p.src).unwrap_or_else(|e| panic!("{}: the fixture does not parse: {e}", p.name))
}

/// Every planted case is red against the committed baseline and the merge base's.
#[test]
fn must_fail_every_planted_os_branch_turns_the_gate_red() {
    let baseline = real_baseline();
    let mut failures = Vec::new();
    for p in &PLANTS {
        let plant = planted(p);
        if !plant.iter().any(|s| s.kind == p.expect) {
            failures.push(format!("{}: the classifier found no class ({}) site, found {:?}", p.name, p.expect, plant));
            continue;
        }
        let mut measured = real_sites().clone();
        measured.extend(plant);
        let probs = problems(&measured, &baseline, Some(&baseline));
        if !probs.iter().any(|l| l.starts_with("NEW OS branch")) {
            failures.push(format!("{}: the gate stayed green", p.name));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// 11: the plant AND a baseline line for it in the same change: green against the PR's own baseline, red against the merge base.
#[test]
fn must_fail_plant_plus_baseline_bump_in_the_same_change() {
    let baseline = real_baseline();
    let plant = planted(&PLANTS[0]);
    assert!(!plant.is_empty());
    let mut measured = real_sites().clone();
    measured.extend(plant.clone());
    let mut bumped = baseline.clone();
    bumped.extend(plant.iter().map(Site::key));
    bumped.sort();
    // the PR's own tree agrees with itself ...
    assert!(problems(&measured, &bumped, None).is_empty(), "the bump must look consistent on its own, or this fixture proves nothing");
    // ... and the merge-base comparison is what catches it
    let probs = problems(&measured, &bumped, Some(&baseline));
    assert!(probs.iter().any(|l| l.starts_with("baseline GREW")), "the baseline bump went unnoticed: {probs:?}");
}

/// 12: one planted site and one existing site removed elsewhere (the count is unchanged): the per-site list sees it.
#[test]
fn must_fail_plant_plus_removing_another_site_keeps_the_count_but_not_the_sites() {
    let baseline = real_baseline();
    let mut measured = real_sites().clone();
    assert!(!measured.is_empty(), "the baseline has sites to swap");
    let removed = measured.remove(0);
    measured.extend(planted(&PLANTS[0]));
    assert_eq!(measured.len(), real_sites().len(), "the swap keeps the count");
    let probs = problems(&measured, &baseline, Some(&baseline));
    assert!(probs.iter().any(|l| l.starts_with("NEW OS branch")), "the swap went unnoticed: {probs:?}");
    assert!(probs.iter().any(|l| l.contains(&removed.key())), "the removed site is reported stale: {probs:?}");
}

/// 18: a repeated key reports each site's OWN line (two `cfg!(windows)` in one fn).
#[test]
fn a_repeated_key_prints_each_sites_own_line() {
    let src = "fn f() -> bool {\n    let a = cfg!(windows);\n\n\n    let b = cfg!(windows);\n    a && b\n}\n";
    let sites = counted(SHARED, src);
    assert_eq!(sites.len(), 2);
    let probs = problems(&sites, &[], None);
    assert!(probs.iter().any(|l| l.contains("(line 2)")), "{probs:?}");
    assert!(probs.iter().any(|l| l.contains("(line 5)")), "{probs:?}");
}

// ---------------------------------------------------------------------------------------------
// must-pass fixtures: what the gate must NOT count
// ---------------------------------------------------------------------------------------------

fn counted(path: &str, src: &str) -> Vec<Site> {
    counted_sites(path, src).unwrap_or_else(|e| panic!("fixture does not parse: {e}"))
}

#[test]
fn whole_item_cfgs_and_test_code_are_not_counted() {
    let src = "\
#[cfg(unix)]\nfn only_unix() {}\n\
#[cfg(not(unix))]\nfn only_unix() {}\n\
#[cfg(target_os = \"linux\")]\nmod linux_only { pub fn f() { let _ = 1; } }\n\
struct S;\nimpl S {\n    #[cfg(windows)]\n    fn w(&self) {}\n}\n\
fn shared() -> bool {\n    #[cfg(feature = \"x\")]\n    let _a = 1;\n    cfg!(debug_assertions)\n}\n\
#[cfg(test)]\nmod tests {\n    fn t() {\n        #[cfg(unix)]\n        let _x = 1;\n        let _ = cfg!(windows);\n    }\n}\n\
#[test]\nfn a_test() {\n    #[cfg(unix)]\n    let _x = 1;\n}\n";
    assert_eq!(counted(SHARED, src), Vec::<Site>::new());
}

#[test]
fn cfg_test_hides_only_its_own_item() {
    // the item after a `#[cfg(test)] use` is still scanned (the old gate stopped at the first column-0 cfg(test))
    let src = "#[cfg(test)]\nuse std::fmt;\nfn f() {\n    #[cfg(unix)]\n    let _p = 1;\n}\n#[cfg(test)]\nfn g() {\n    #[cfg(unix)]\n    let _q = 1;\n}\n";
    let sites = counted(SHARED, src);
    assert_eq!(sites.len(), 1, "{sites:?}");
    assert_eq!(sites[0].func, "f");
}

#[test]
fn every_node_kind_is_classified() {
    let src = "\
struct S {\n    #[cfg(unix)]\n    a: u32,\n}\n\
enum E {\n    #[cfg(unix)]\n    A,\n}\n\
fn f(#[cfg(unix)] _x: u32, v: u32) -> u32 {\n    let _s = S { #[cfg(unix)] a: 1 };\n    match v {\n        #[cfg(windows)]\n        0 => 1,\n        _ => 2,\n    }\n}\n\
fn g() {\n    #[cfg(unix)]\n    fn helper() {}\n    #[cfg(unix)]\n    const C: u32 = 1;\n}\n\
fn h() {\n    let _b = format!(\"{}\", cfg!(target_env = \"gnu\"));\n}\n";
    let mut nodes: Vec<String> = counted(SHARED, src).iter().map(|s| format!("{}:{}:{}", s.kind, s.func, s.node)).collect();
    nodes.sort();
    for want in ["b:<module>:variant", "b:<module>:field", "b:f:arm", "b:f:field-value", "b:f:param", "b:g:item-in-fn", "c:h:cfg!"] {
        assert!(nodes.iter().any(|n| n.starts_with(want)), "{want} missing from {nodes:?}");
    }
}

#[test]
fn only_the_declared_platform_modules_are_exempt() {
    for p in PLATFORM_MODULES {
        assert!(is_platform_module(p), "{p}");
    }
    assert!(is_platform_module("crates/windjammer-runtime/src/platform/native/fs.rs"));
    assert!(!is_platform_module("src/cli/x/platform.rs"));
    assert!(!is_platform_module("crates/other/src/platform.rs"));
    assert!(!is_platform_module("src/platform_helpers.rs"));
}

/// A `#[cfg(test)] mod x;` declaration hides the file it names (and what that file declares), nothing else.
#[test]
fn out_of_line_test_modules_are_hidden_by_their_declaration() {
    let dir = Scratch::new("platform-cfg-tree");
    std::fs::create_dir_all(dir.join("src/t")).unwrap();
    let plant = "fn f() {\n    #[cfg(unix)]\n    let _p = 1;\n}\n";
    std::fs::write(dir.join("src/lib.rs"), "#[cfg(test)]\nmod t;\nmod shared;\n#[cfg(test)]\n#[path = \"alt_tests.rs\"]\nmod alt;\n").unwrap();
    std::fs::write(dir.join("src/t.rs"), format!("mod deeper;\n{plant}")).unwrap();
    std::fs::write(dir.join("src/t/deeper.rs"), plant).unwrap();
    std::fs::write(dir.join("src/alt_tests.rs"), plant).unwrap();
    std::fs::write(dir.join("src/shared.rs"), plant).unwrap();
    let sites = scan_tree(&dir).unwrap();
    let files: Vec<&str> = sites.iter().map(|s| s.file.as_str()).collect();
    assert_eq!(files, vec!["src/shared.rs"], "only the shared file counts: {sites:?}");
}

#[test]
fn a_file_that_does_not_parse_is_an_error_not_a_pass() {
    assert!(scan_source(SHARED, "fn f( {").is_err());
}

// ---------------------------------------------------------------------------------------------
// registry: every cfg attribute name and every cfg key is classed, and the gate is red for each platform one
// ---------------------------------------------------------------------------------------------

/// One predicate sample per key row: `(predicate text, must the gate count it)`.
fn samples(key: &str, class: KeyClass) -> Vec<(String, bool)> {
    let bare = matches!(key, "unix" | "windows" | "test" | "debug_assertions" | "overflow_checks" | "ub_checks" | "contract_checks" | "doc" | "docsrs" | "miri" | "clippy" | "rustfmt" | "tarpaulin" | "proc_macro" | "fmt_debug" | "target_thread_local");
    match class {
        KeyClass::Platform if bare => vec![(key.to_string(), true)],
        KeyClass::Platform => vec![(format!("{key} = \"sample\""), true)],
        KeyClass::WasmArch => vec![
            (format!("{key} = \"wasm32\""), true),
            (format!("{key} = \"wasm64\""), true),
            (format!("{key} = \"x86_64\""), false),
            (format!("{key} = \"aarch64\""), false),
        ],
        KeyClass::Other if bare => vec![(key.to_string(), false)],
        KeyClass::Other => vec![(format!("{key} = \"sample\""), false)],
    }
}

/// The source that puts `pred` behind attribute `attr` on a statement in a shared fn.
fn attr_source(attr: &str, pred: &str) -> String {
    let body = if attr == "cfg" { format!("#[cfg({pred})]") } else { format!("#[{attr}({pred}, allow(unused_mut))]") };
    format!("fn f() {{\n    {body}\n    let _p = 1;\n}}\n")
}

/// Walks every attribute name in `CFG_ATTRS` and every row of `KEYS` against the classifier built on `table`. Empty
/// means the table agrees with `KEYS` on all of them (a row missing from `table` is a failure).
fn registry_failures(table: &[(&str, KeyClass)]) -> Vec<String> {
    let mut failures = Vec::new();
    for attr in CFG_ATTRS {
        for (key, class) in KEYS {
            for (pred, counted) in samples(key, *class) {
                let wrappers = if counted { vec![pred.clone(), format!("not({pred})"), format!("any(feature = \"x\", {pred})"), format!("all({pred}, feature = \"x\")")] } else { vec![pred.clone()] };
                for p in wrappers {
                    let src = attr_source(attr, &p);
                    let sites = scan_source_with(table, SHARED, &src).unwrap_or_else(|e| panic!("{e}")).sites;
                    let got: Vec<char> = sites.iter().map(|s| s.kind).collect();
                    let ok = if counted { got == vec!['b'] } else { got.is_empty() };
                    if !ok {
                        failures.push(format!("#[{attr}({p})]: expected {}, got {got:?}", if counted { "one class (b) site" } else { "no site" }));
                    }
                }
                if attr == "cfg" {
                    let src = format!("fn f() -> bool {{\n    cfg!({pred})\n}}\n");
                    let got: Vec<char> = scan_source_with(table, SHARED, &src).unwrap().sites.iter().map(|s| s.kind).collect();
                    let ok = if counted { got == vec!['c'] } else { got.is_empty() };
                    if !ok {
                        failures.push(format!("cfg!({pred}): expected {}, got {got:?}", if counted { "one class (c) site" } else { "no site" }));
                    }
                }
            }
        }
    }
    failures
}

#[test]
fn registry_every_cfg_attribute_name_and_key_is_classed() {
    let f = registry_failures(KEYS);
    assert!(f.is_empty(), "{}", f.join("\n"));
}

/// The registry test can fail: dropping any single row of the table makes it red.
#[test]
fn registry_is_red_when_any_classification_is_removed() {
    for i in 0..KEYS.len() {
        let mut table: Vec<(&str, KeyClass)> = KEYS.to_vec();
        let removed = table.remove(i);
        assert!(!registry_failures(&table).is_empty(), "removing the row {removed:?} left the registry test green");
    }
}

#[test]
fn registry_keys_are_unique_and_attribute_names_are_the_cfg_family() {
    let mut names: Vec<&str> = KEYS.iter().map(|(k, _)| *k).collect();
    names.sort();
    let before = names.len();
    names.dedup();
    assert_eq!(before, names.len(), "a key is classed twice");
    assert_eq!(CFG_ATTRS, ["cfg", "cfg_attr"]);
}

#[test]
fn an_unclassified_key_or_cfg_spelling_is_a_u_site_that_fails_the_gate() {
    for src in [
        "fn f() {\n    #[cfg(some_new_flag)]\n    let _p = 1;\n}\n",
        "#[cfg(some_new_flag)]\nfn g() {}\n",
        "fn f() -> bool {\n    cfg!(some_new_flag)\n}\n",
        "fn f() {\n    #[cfg_eval]\n    let _p = 1;\n}\n",
    ] {
        let sites = counted(SHARED, src);
        assert!(sites.iter().any(|s| s.kind == 'u'), "{src}: {sites:?}");
        assert!(problems(&sites, &[], None).iter().any(|l| l.starts_with("UNCLASSIFIED")), "{src}");
    }
}

#[test]
fn whole_item_cfg_attr_is_not_counted_but_one_in_a_fn_is() {
    let src = "#[cfg_attr(windows, derive(Debug))]\nstruct S;\n#[cfg_attr(unix, allow(dead_code))]\nfn g() {}\nfn f() {\n    #[cfg_attr(unix, allow(unused_variables))]\n    let _p = 1;\n}\n";
    let sites = counted(SHARED, src);
    assert_eq!(sites.len(), 1, "{sites:?}");
    assert_eq!(sites[0].func, "f");
    assert!(sites[0].pred.starts_with("cfg_attr "));
    // `cfg_attr(test, ..)` never hides the item
    assert_eq!(counted(SHARED, "#[cfg_attr(test, derive(Debug))]\nfn f() {\n    #[cfg(unix)]\n    let _p = 1;\n}\n").len(), 1);
}

// ---------------------------------------------------------------------------------------------
// the merge-base comparison in real git repositories
// ---------------------------------------------------------------------------------------------

fn scratch(name: &str) -> Scratch {
    Scratch::new(&format!("platform-cfg-{name}"))
}

fn run_git(dir: &Path, args: &[&str]) -> String {
    git_in(dir, &["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false", "-c", "core.hooksPath=/dev/null"].iter().chain(args).copied().collect::<Vec<_>>().as_slice())
        .unwrap_or_else(|e| panic!("{e}"))
}

/// A repo with `main` (a baseline of `base_lines`) and a `feature` branch checked out whose baseline has `feature_lines`.
fn repo_with(name: &str, base_lines: &[&str], feature_lines: &[&str]) -> Scratch {
    let d = scratch(name);
    run_git(&d, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(d.join("scripts/ci")).unwrap();
    std::fs::write(d.join(BASELINE_PATH), base_lines.join("\n") + "\n").unwrap();
    run_git(&d, &["add", "."]);
    run_git(&d, &["commit", "-q", "-m", "base"]);
    run_git(&d, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(d.join(BASELINE_PATH), feature_lines.join("\n") + "\n").unwrap();
    run_git(&d, &["commit", "-q", "--allow-empty", "-am", "feature"]);
    d
}

const REQUIRED: Policy = Policy { require: true, allow_introduce: false };
const REQUIRED_INTRODUCING: Policy = Policy { require: true, allow_introduce: true };
const LOCAL: Policy = Policy { require: false, allow_introduce: false };

/// Plant plus a baseline bump, through real git and the same verdict function the CI test uses, with the
/// WJ_REQUIRE_MERGE_BASE rule on. Red.
#[test]
fn must_fail_plant_plus_bump_is_red_through_real_git_with_the_base_required() {
    let planted = Site { kind: 'b', file: SHARED.into(), func: "f".into(), node: "let".into(), pred: "unix".into(), line: 3 };
    let d = repo_with("bump", &["b|a.rs|f|let|unix"], &["b|a.rs|f|let|unix", &planted.key()]);
    let baseline = parse_baseline(&std::fs::read_to_string(d.join(BASELINE_PATH)).unwrap());
    let measured = vec![Site { kind: 'b', file: "a.rs".into(), func: "f".into(), node: "let".into(), pred: "unix".into(), line: 1 }, planted];
    for policy in [REQUIRED, REQUIRED_INTRODUCING] {
        let base = merge_base_baseline_in(&d, Some("refs/heads/main"));
        let probs = merge_base_verdict(base, policy, &measured, &baseline).expect("the base is available");
        assert!(probs.iter().any(|l| l.starts_with("baseline GREW")), "{policy:?}: {probs:?}");
    }
}

#[test]
fn a_shrinking_baseline_is_green_against_the_merge_base() {
    let d = repo_with("shrink", &["b|a.rs|f|let|unix", "b|a.rs|g|let|unix"], &["b|a.rs|f|let|unix"]);
    let base = merge_base_baseline_in(&d, Some("refs/heads/main"));
    let measured = vec![Site { kind: 'b', file: "a.rs".into(), func: "f".into(), node: "let".into(), pred: "unix".into(), line: 1 }];
    let probs = merge_base_verdict(base, REQUIRED, &measured, &["b|a.rs|f|let|unix".to_string()]).unwrap();
    assert!(probs.is_empty(), "{probs:?}");
}

/// `main` predates the baseline file (a README only); `feature` adds the file with `feature_lines`.
fn repo_whose_base_predates_the_baseline(name: &str, feature_lines: &[&str]) -> Scratch {
    let d = scratch(name);
    run_git(&d, &["init", "-q", "-b", "main"]);
    std::fs::write(d.join("README"), "x").unwrap();
    run_git(&d, &["add", "."]);
    run_git(&d, &["commit", "-q", "-m", "base"]);
    run_git(&d, &["checkout", "-q", "-b", "feature"]);
    std::fs::create_dir_all(d.join("scripts/ci")).unwrap();
    std::fs::write(d.join(BASELINE_PATH), feature_lines.join("\n") + "\n").unwrap();
    run_git(&d, &["add", "."]);
    run_git(&d, &["commit", "-q", "-m", "feature"]);
    d
}

/// The review's attack (round 2): a plant plus a baseline bump, checked against a base that predates the baseline file
/// (the stale public next/v0.50.0 snapshot). Under the require flag a base without the file is red unless the change
/// opts in as the one that introduces the gate: the stale base no longer turns the comparison into a vacuous pass.
#[test]
fn must_fail_plant_plus_bump_against_a_base_that_predates_the_baseline_is_red_when_required() {
    let planted = Site { kind: 'b', file: SHARED.into(), func: "f".into(), node: "let".into(), pred: "windows".into(), line: 3 };
    let d = repo_whose_base_predates_the_baseline("stale", &["b|a.rs|f|let|unix", &planted.key()]);
    let baseline = parse_baseline(&std::fs::read_to_string(d.join(BASELINE_PATH)).unwrap());
    let measured = vec![Site { kind: 'b', file: "a.rs".into(), func: "f".into(), node: "let".into(), pred: "unix".into(), line: 1 }, planted];
    let base = merge_base_baseline_in(&d, Some("refs/heads/main"));
    assert!(matches!(base, Base::Introduced { added_by_change: true }), "{base:?}");
    let err = merge_base_verdict(base, REQUIRED, &measured, &baseline).expect_err("a stale base must not pass under the require flag");
    assert!(err.contains("WJ_PLATFORM_CFG_ALLOW_INTRODUCE"), "{err}");
    // without the require flag (a local run) it stays a note
    assert!(merge_base_verdict(merge_base_baseline_in(&d, Some("refs/heads/main")), LOCAL, &measured, &baseline).unwrap().is_empty());
}

/// The introducing change itself: the base has no file, this change adds it, and the opt-in is set. Green.
#[test]
fn the_change_that_adds_the_baseline_passes_only_with_the_opt_in() {
    let d = repo_whose_base_predates_the_baseline("introduce", &["b|a.rs|f|let|unix"]);
    let measured = vec![Site { kind: 'b', file: "a.rs".into(), func: "f".into(), node: "let".into(), pred: "unix".into(), line: 1 }];
    let baseline = vec!["b|a.rs|f|let|unix".to_string()];
    let ok = merge_base_verdict(merge_base_baseline_in(&d, Some("refs/heads/main")), REQUIRED_INTRODUCING, &measured, &baseline);
    assert!(ok.as_ref().is_ok_and(|p| p.is_empty()), "{ok:?}");
    assert!(merge_base_verdict(merge_base_baseline_in(&d, Some("refs/heads/main")), REQUIRED, &measured, &baseline).is_err());
}

/// The opt-in alone is not enough: the baseline must be added by a commit in merge-base..HEAD.
#[test]
fn the_opt_in_does_not_pass_a_base_without_the_file_when_this_change_does_not_add_it() {
    let d = scratch("absent");
    run_git(&d, &["init", "-q", "-b", "main"]);
    std::fs::write(d.join("README"), "x").unwrap();
    run_git(&d, &["add", "."]);
    run_git(&d, &["commit", "-q", "-m", "base"]);
    run_git(&d, &["checkout", "-q", "-b", "feature"]);
    let base = merge_base_baseline_in(&d, Some("refs/heads/main"));
    assert!(matches!(base, Base::Introduced { added_by_change: false }), "{base:?}");
    assert!(merge_base_verdict(base, REQUIRED_INTRODUCING, &[], &[]).is_err());
    assert!(merge_base_verdict(merge_base_baseline_in(&d, Some("refs/heads/main")), LOCAL, &[], &[]).unwrap().is_empty());
}

/// A git error while reading the merge base's tree (not "path absent") fails closed, required or not.
#[test]
fn a_git_error_reading_the_merge_base_fails_closed() {
    let d = repo_with("giterr", &["b|a.rs|f|let|unix"], &["b|a.rs|f|let|unix"]);
    let tree = git_in(&d, &["rev-parse", "refs/heads/main^{tree}"]).unwrap();
    let obj = d.join(".git/objects").join(&tree[..2]).join(&tree[2..]);
    assert!(obj.is_file(), "the tree is a loose object in this fixture");
    std::fs::remove_file(&obj).unwrap();
    let base = merge_base_baseline_in(&d, Some("refs/heads/main"));
    assert!(matches!(base, Base::GitError(_)), "a missing tree object is a git error, not an absent baseline: {base:?}");
    for policy in [REQUIRED, LOCAL] {
        let base = merge_base_baseline_in(&d, Some("refs/heads/main"));
        assert!(merge_base_verdict(base, policy, &[], &[]).is_err(), "{policy:?}");
    }
}

/// A shallow clone has no merge base: a note by default, an error under WJ_REQUIRE_MERGE_BASE.
#[test]
fn a_shallow_clone_is_not_checked_by_default_and_an_error_when_required() {
    let src = repo_with("shallow-src", &["b|a.rs|f|let|unix"], &["b|a.rs|f|let|unix"]);
    let d = scratch("shallow");
    git_in(
        &src,
        &[
            "clone",
            "-q",
            "--depth",
            "1",
            "--no-single-branch",
            &src.file_url(),
            &d.to_string_lossy(),
        ],
    )
    .unwrap();
    let base = merge_base_baseline_in(&d, Some("refs/remotes/origin/main"));
    assert!(matches!(base, Base::Unavailable(_)), "{base:?}");
    assert!(merge_base_verdict(merge_base_baseline_in(&d, Some("refs/remotes/origin/main")), LOCAL, &[], &[]).unwrap().is_empty());
    assert!(merge_base_verdict(base, REQUIRED, &[], &[]).is_err());
}

// ---------------------------------------------------------------------------------------------
// CI wiring: the merge-base check runs on every per-PR lane, against the base `ci.sh submit` recorded
// ---------------------------------------------------------------------------------------------

/// The lane step never reads a base branch of the lane's repo (the public next/v0.50.0 can be a stale snapshot): it
/// takes the merge base `ci.sh submit` recorded in the job-spec commit, and `ci.sh submit` looks the merge base up on
/// the same branch the local test does, and schedules the step with every Linux suite run.
#[test]
fn the_ci_step_uses_the_recorded_merge_base_and_every_linux_suite_run_schedules_it() {
    let script = std::fs::read_to_string(root().join("scripts/ci/platform-cfg-merge-base.sh")).expect("the CI step script exists");
    assert!(script.contains("WJ_REQUIRE_MERGE_BASE=1"), "the step must require the merge base");
    assert!(script.contains("--unshallow"), "the step must fetch the history the merge base needs");
    assert!(script.contains("trailer Platform-cfg-base") && script.contains("WJ_PLATFORM_CFG_BASE=\"$base\""), "the step must use the recorded base");
    assert!(script.contains("trailer Platform-cfg-allow-introduce") && script.contains("WJ_PLATFORM_CFG_ALLOW_INTRODUCE="), "the step must pass the recorded opt-in");
    assert!(!script.contains("refs/heads/"), "the step must never fetch or read a base branch of the lane's repo");
    let steps = std::fs::read_to_string(root().join("scripts/ci/jobs/platform-cfg.steps")).expect("the steps file exists");
    assert!(steps.lines().any(|l| l.starts_with("linux:") && l.contains("scripts/ci/platform-cfg-merge-base.sh")), "no linux: step runs the script");
    let ci = std::fs::read_to_string(root().join("scripts/wj/ci.wj")).expect("scripts/wj/ci.wj exists");
    assert!(ci.contains(&format!("base_ref: \"refs/heads/{}\"", BASE_BRANCHES[0])), "ci.wj looks the merge base up on another branch than BASE_BRANCHES[0]");
    assert!(ci.contains("const BASE_TRAILER: string = \"Platform-cfg-base\""), "ci.wj must record the Platform-cfg-base trailer");
    assert!(ci.contains("const INTRODUCE_TRAILER: string = \"Platform-cfg-allow-introduce\""), "ci.wj must record the opt-in trailer");
    assert!(ci.contains(&format!("const PLATFORM_CFG_BASELINE: string = \"{BASELINE_PATH}\"")), "ci.wj must test the same baseline path");
    assert!(ci.contains("const PER_PR_STEPS: string = \"platform-cfg\""), "the per-PR Linux suite shard must run #platform-cfg");
}

/// Behavioral pin for the lane step: run the real script in a scratch repo with a stub `cargo` and read what it hands the
/// check. The base is the trailer's value, never a re-read of a remote-tracking ref (a stale or moved `origin/next` must not
/// change it), the opt-in follows the trailer, and a base that is not an ancestor of HEAD fails the step.
#[cfg(unix)]
#[test]
fn the_ci_step_hands_the_check_exactly_the_recorded_base_and_opt_in() {
    use std::os::unix::fs::PermissionsExt;
    let d = scratch("step-behavior");
    std::fs::create_dir_all(d.join("scripts/ci")).unwrap();
    std::fs::create_dir_all(d.join("scripts/lib")).unwrap();
    std::fs::create_dir_all(d.join("bin")).unwrap();
    for f in ["scripts/ci/platform-cfg-merge-base.sh", "scripts/lib/test-count.sh"] {
        std::fs::copy(root().join(f), d.join(f)).unwrap();
    }
    let stub = "#!/bin/sh\nprintf 'BASE=%s\\nREQUIRE=%s\\nALLOW=%s\\n' \"$WJ_PLATFORM_CFG_BASE\" \"$WJ_REQUIRE_MERGE_BASE\" \"$WJ_PLATFORM_CFG_ALLOW_INTRODUCE\" > \"$STEP_PROBE\"\necho 'test result: ok. 1 passed; 0 failed'\n";
    std::fs::write(d.join("bin/cargo"), stub).unwrap();
    std::fs::set_permissions(d.join("bin/cargo"), std::fs::Permissions::from_mode(0o755)).unwrap();
    git_in(&d, &["init", "-q", "-b", "main"]).unwrap();
    for (k, v) in [("user.name", "t"), ("user.email", "t@example.invalid"), ("commit.gpgsign", "false"), ("core.hooksPath", "/dev/null")] {
        git_in(&d, &["config", k, v]).unwrap();
    }
    git_in(&d, &["add", "-A"]).unwrap();
    git_in(&d, &["commit", "-q", "-m", "recorded base"]).unwrap();
    let recorded = git_in(&d, &["rev-parse", "HEAD"]).unwrap();
    std::fs::write(d.join("x.txt"), "x").unwrap();
    git_in(&d, &["add", "-A"]).unwrap();
    git_in(&d, &["commit", "-q", "-m", "work"]).unwrap();
    // a remote-tracking ref of the base branch at ANOTHER commit (a moved or stale origin/next): the step must not read it
    let work = git_in(&d, &["rev-parse", "HEAD"]).unwrap();
    git_in(&d, &["update-ref", &format!("refs/remotes/origin/{}", BASE_BRANCHES[0]), &work]).unwrap();
    let orphan_tree = git_in(&d, &["write-tree"]).unwrap();
    let orphan = git_in(&d, &["commit-tree", &orphan_tree, "-m", "orphan"]).unwrap();
    let path = format!("{}:{}", d.join("bin").display(), std::env::var("PATH").unwrap_or_default());
    // bash, as the CI step runs it (`bash scripts/ci/platform-cfg-merge-base.sh`): the script uses [[ ]], which dash (sh on Linux) rejects
    let run = |trailers: &str| -> (bool, String) {
        git_in(&d, &["commit", "-q", "--allow-empty", "-m", &format!("ci job\n\n{trailers}")]).unwrap();
        let probe = d.join("probe.txt");
        let _ = std::fs::remove_file(&probe);
        let out = Command::new("bash").arg(d.join("scripts/ci/platform-cfg-merge-base.sh")).current_dir(&d).env("PATH", &path).env("STEP_PROBE", &probe).env("PLATFORM_CFG_REMOTE", "origin")
            .env_remove("PLATFORM_CFG_PR_BASE").env("TMPDIR", &d).output().unwrap();
        (out.status.success(), std::fs::read_to_string(&probe).unwrap_or_default())
    };
    let (ok, probe) = run(&format!("Platform-cfg-base: {recorded}\nPlatform-cfg-allow-introduce: no"));
    assert!(ok, "a recorded ancestor base with no opt-in runs the check");
    assert_eq!(probe, format!("BASE={recorded}\nREQUIRE=1\nALLOW=\n"), "the check gets the trailer's base, not a re-read ref, and no opt-in");
    let (ok, probe) = run(&format!("Platform-cfg-base: {recorded}\nPlatform-cfg-allow-introduce: yes"));
    assert!(ok);
    assert_eq!(probe, format!("BASE={recorded}\nREQUIRE=1\nALLOW=1\n"), "yes passes the opt-in");
    let (ok, probe) = run(&format!("Platform-cfg-base: {orphan}\nPlatform-cfg-allow-introduce: no"));
    assert!(!ok && probe.is_empty(), "a base that is not an ancestor of HEAD fails the step before the check runs");
    // pull-request mode: no trailers; the base is merge-base(HEAD, PLATFORM_CFG_PR_BASE), and the opt-in is yes only when
    // that tip has no baseline file (this scratch repo has none)
    let run_pr = |pr_base: &str| -> (bool, String) {
        git_in(&d, &["commit", "-q", "--allow-empty", "-m", "pr head, no trailers"]).unwrap();
        let probe = d.join("probe.txt");
        let _ = std::fs::remove_file(&probe);
        let out = Command::new("bash").arg(d.join("scripts/ci/platform-cfg-merge-base.sh")).current_dir(&d).env("PATH", &path).env("STEP_PROBE", &probe).env("PLATFORM_CFG_REMOTE", "origin")
            .env("PLATFORM_CFG_PR_BASE", pr_base).env("TMPDIR", &d).output().unwrap();
        (out.status.success(), std::fs::read_to_string(&probe).unwrap_or_default())
    };
    let (ok, probe) = run_pr(&recorded);
    assert!(ok, "a PR base tip that is an ancestor of HEAD runs the check");
    assert_eq!(probe, format!("BASE={recorded}\nREQUIRE=1\nALLOW=1\n"), "the check gets the merge base with the PR base tip");
    let (ok, probe) = run_pr(&orphan);
    assert!(!ok && probe.is_empty(), "a PR base tip with no merge base fails the step before the check runs");
    let (ok, probe) = run_pr("not-a-sha");
    assert!(!ok && probe.is_empty(), "a malformed PR base fails the step before the check runs");
}
