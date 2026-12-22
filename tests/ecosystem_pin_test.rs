//! One pinned windjammer-ecosystem commit: `scripts/ci/ecosystem.ref`.
//!
//! The scripts under scripts/wj import packages from windjammer-ecosystem, so a test run against another commit of it tests a
//! different program: when this tree removed `std::process::run_with_output`, runs that took the ecosystem's default branch (whose
//! wj-proc still called it) failed in every script test. So every workflow that checks the ecosystem out takes the commit from the
//! one file: the three push workflows through an `eco_pin` step, the offload lane through its plan job (where a submission's
//! `--ecosystem-ref` wins). A checkout with no `ref:` (the default branch) or with a sha of its own fails here.

use std::fs;
use std::path::{Path, PathBuf};

const REPO: &str = "repository: jeffreyfriedman/windjammer-ecosystem";
const FROM_STEP: &str = "ref: ${{ steps.eco_pin.outputs.ref }}";
const FROM_PLAN: &str = "ref: ${{ needs.plan.outputs.eco_ref }}";
const READ_PIN: &str = "ref=$(grep -xE '[0-9a-f]{40}' scripts/ci/ecosystem.ref)";

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn is_sha(l: &str) -> bool {
    l.len() == 40 && l.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
}

/// The commits a pin file names: every line that is not a comment, which must be one full sha.
fn pinned(text: &str) -> Result<String, String> {
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    match lines[..] {
        [one] if is_sha(one) => Ok(one.to_string()),
        _ => Err(format!(
            "scripts/ci/ecosystem.ref must hold one full 40-hex commit sha, it holds {lines:?}"
        )),
    }
}

/// What is wrong with the ecosystem checkouts of one workflow.
fn findings(file: &str, text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate().filter(|(_, l)| l.trim() == REPO) {
        let indent = line.len() - line.trim_start().len();
        let sibling = |l: &&&str| l.len() - l.trim_start().len() >= indent && !l.trim().is_empty();
        let below = lines[i..].iter().take_while(sibling);
        let above = lines[..i].iter().rev().take_while(sibling);
        let at = format!("{file}:{}", i + 1);
        match below
            .chain(above)
            .map(|l| l.trim())
            .find(|l| l.starts_with("ref:"))
        {
            None => out.push(format!(
                "{at}: checks out the ecosystem's default branch (no `ref:`)"
            )),
            Some(FROM_STEP) if text.contains(READ_PIN) => {}
            Some(FROM_PLAN) if text.contains("eco_ref: ${{ steps.m.outputs.eco_ref }}") => {}
            Some(other) => out.push(format!(
                "{at}: `{other}` does not come from scripts/ci/ecosystem.ref"
            )),
        }
    }
    out
}

fn workflows() -> Vec<(String, String)> {
    let dir = root().join(".github/workflows");
    let mut v: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| {
            (
                e.file_name().to_string_lossy().to_string(),
                fs::read_to_string(e.path()).unwrap().replace('\r', ""),
            )
        })
        .collect();
    v.sort();
    v
}

#[test]
fn every_workflow_takes_the_pinned_ecosystem_commit() {
    pinned(&fs::read_to_string(root().join("scripts/ci/ecosystem.ref")).unwrap()).unwrap();
    let flows = workflows();
    let users = flows.iter().filter(|(_, t)| t.contains(REPO)).count();
    assert!(
        users >= 4,
        "the checkouts this gate reads are gone or spelled differently: {users} workflows found"
    );
    let bad: Vec<String> = flows.iter().flat_map(|(f, t)| findings(f, t)).collect();
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn an_unpinned_or_separately_pinned_checkout_fails() {
    let flows = workflows();
    for file in ["test.yml", "publish.yml", "readiness.yml", "offload.yml"] {
        let text = &flows.iter().find(|(f, _)| f == file).unwrap().1;
        assert_eq!(findings(file, text), Vec::<String>::new());
        let used = if file == "offload.yml" {
            FROM_PLAN
        } else {
            FROM_STEP
        };
        let own_sha = text.replace(used, "ref: 8319912793912a7c5ea4eb1a7d5be8d25e1af701");
        assert!(
            findings(file, &own_sha)[0].contains("does not come from"),
            "{file}: a second pin passed"
        );
        let branch = text.replace(used, "fetch-depth: 1");
        assert!(
            findings(file, &branch)[0].contains("default branch"),
            "{file}: an unpinned checkout passed"
        );
    }
    let unread = flows
        .iter()
        .find(|(f, _)| f == "test.yml")
        .unwrap()
        .1
        .replace(READ_PIN, "ref=main");
    assert_eq!(
        findings("test.yml", &unread).len(),
        1,
        "a step that does not read the file passed"
    );
    let sha = "8319912793912a7c5ea4eb1a7d5be8d25e1af701";
    assert_eq!(pinned(&format!("# why\n{sha}\n")).as_deref(), Ok(sha));
    for bad in ["", "main\n", "83199127\n", &format!("{sha}\n{sha}\n")] {
        assert!(pinned(bad).is_err(), "{bad:?} passed as a pin");
    }
}

/// The plan job's own lines, run by bash on a planted tree: (exit ok, the eco_ref it wrote).
#[cfg(unix)]
fn plan_eco_ref(job: &str, pin: Option<&str>) -> (bool, Option<String>) {
    let flow = workflows()
        .into_iter()
        .find(|(f, _)| f == "offload.yml")
        .unwrap()
        .1;
    let from = flow
        .find("          # the ecosystem sibling the shards check out")
        .expect("the plan job's ecosystem lines");
    let last = "echo \"eco_ref=$eco\" >> \"$GITHUB_OUTPUT\"\n";
    let to = from
        + flow[from..]
            .find(last)
            .expect("the plan job writes eco_ref")
        + last.len();
    let dir = tempfile::tempdir().unwrap();
    let put = |p: &str, text: &str| {
        let p: PathBuf = dir.path().join(p);
        fs::create_dir_all(p.parent().unwrap_or(Path::new("."))).unwrap();
        fs::write(p, text).unwrap();
    };
    put(".ci/job.toml", job);
    if let Some(pin) = pin {
        put("scripts/ci/ecosystem.ref", pin);
    }
    let out = std::process::Command::new("bash")
        .args(["-c", &format!("set -eu\n{}", &flow[from..to])])
        .current_dir(dir.path())
        .env("GITHUB_OUTPUT", dir.path().join("out"))
        .output()
        .unwrap();
    let wrote = fs::read_to_string(dir.path().join("out")).ok();
    (
        out.status.success(),
        wrote.and_then(|t| t.trim().strip_prefix("eco_ref=").map(str::to_string)),
    )
}

#[cfg(unix)]
#[test]
fn the_offload_lane_uses_the_tested_trees_pin_unless_the_submission_names_one() {
    let (pin, named) = ("a".repeat(40), "b".repeat(40));
    let file = format!("# why\n{pin}\n");
    let job = "id = \"x\"\n";
    let with_ref = format!("{job}ecosystem_ref = \"{named}\"\n");
    assert_eq!(
        plan_eco_ref(job, Some(&file)),
        (true, Some(pin)),
        "no --ecosystem-ref: the tree's pin"
    );
    assert_eq!(
        plan_eco_ref(&with_ref, Some(&file)),
        (true, Some(named)),
        "--ecosystem-ref wins"
    );
    assert_eq!(
        plan_eco_ref(job, None),
        (true, Some(String::new())),
        "a tree older than the pin file"
    );
    assert_eq!(
        plan_eco_ref(job, Some("# why\nmain\n")),
        (false, None),
        "a pin that is no sha stops the run"
    );
    assert_eq!(
        plan_eco_ref(&format!("{job}ecosystem_ref = \"main\"\n"), Some(&file)),
        (false, None)
    );
}
