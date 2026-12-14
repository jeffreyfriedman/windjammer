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
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

/// Branches the merge base is looked up on, in order (bump with the release train). `WJ_PLATFORM_CFG_BASE` overrides.
const BASE_BRANCHES: [&str; 2] = ["next/v0.50.0", "main"];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").arg("-C").arg(root()).args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

enum Base {
    /// The baseline file at the merge base.
    Found(Vec<String>),
    /// The merge base exists but has no baseline file: this change introduces the gate.
    Introduced,
    /// No merge base could be computed (not a git checkout, shallow clone, base branch not fetched).
    Unavailable(String),
}

fn base_ref() -> Option<String> {
    if let Ok(r) = std::env::var("WJ_PLATFORM_CFG_BASE") {
        if !r.is_empty() {
            return Some(r);
        }
    }
    let remotes = git(&["remote"]).unwrap_or_default();
    for b in BASE_BRANCHES {
        for r in remotes.lines() {
            let cand = format!("refs/remotes/{r}/{b}");
            if git(&["rev-parse", "--verify", "-q", &format!("{cand}^{{commit}}")]).is_some() {
                return Some(cand);
            }
        }
        let local = format!("refs/heads/{b}");
        if git(&["rev-parse", "--verify", "-q", &format!("{local}^{{commit}}")]).is_some() {
            return Some(local);
        }
    }
    None
}

fn merge_base_baseline() -> Base {
    let Some(r) = base_ref() else { return Base::Unavailable(format!("none of {BASE_BRANCHES:?} (or WJ_PLATFORM_CFG_BASE) resolves")) };
    let Some(mb) = git(&["merge-base", "HEAD", &r]) else { return Base::Unavailable(format!("no merge base of HEAD and {r} (shallow clone?)")) };
    match git(&["show", &format!("{mb}:{BASELINE_PATH}")]) {
        Some(text) => Base::Found(parse_baseline(&text)),
        None => Base::Introduced,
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
    match merge_base_baseline() {
        Base::Found(base) => {
            let p = problems(real_sites(), &real_baseline(), Some(&base));
            assert!(p.is_empty(), "{}", p.join("\n"));
        }
        Base::Introduced => eprintln!("platform-cfg-gate: the merge base has no baseline yet (this change introduces it); nothing to compare"),
        Base::Unavailable(why) => {
            assert!(
                std::env::var("WJ_REQUIRE_MERGE_BASE").is_err(),
                "WJ_REQUIRE_MERGE_BASE is set but the merge-base check cannot run: {why}"
            );
            eprintln!("platform-cfg-gate: NOT CHECKED against the merge base: {why}");
        }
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
    let empty = std::env::temp_dir().join(format!("wj-platform-cfg-nobaseline-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    let r = load_baseline(&empty);
    let _ = std::fs::remove_dir_all(&empty);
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

const PLANTS: [Plant; 10] = [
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
    let dir = std::env::temp_dir().join(format!("wj-platform-cfg-tree-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src/t")).unwrap();
    let plant = "fn f() {\n    #[cfg(unix)]\n    let _p = 1;\n}\n";
    std::fs::write(dir.join("src/lib.rs"), "#[cfg(test)]\nmod t;\nmod shared;\n#[cfg(test)]\n#[path = \"alt_tests.rs\"]\nmod alt;\n").unwrap();
    std::fs::write(dir.join("src/t.rs"), format!("mod deeper;\n{plant}")).unwrap();
    std::fs::write(dir.join("src/t/deeper.rs"), plant).unwrap();
    std::fs::write(dir.join("src/alt_tests.rs"), plant).unwrap();
    std::fs::write(dir.join("src/shared.rs"), plant).unwrap();
    let sites = scan_tree(&dir).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let files: Vec<&str> = sites.iter().map(|s| s.file.as_str()).collect();
    assert_eq!(files, vec!["src/shared.rs"], "only the shared file counts: {sites:?}");
}

#[test]
fn a_file_that_does_not_parse_is_an_error_not_a_pass() {
    assert!(scan_source(SHARED, "fn f( {").is_err());
}
