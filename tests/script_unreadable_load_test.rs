//! The benchmark scripts under `scripts/wj/` run on a machine whose load cannot be read. `wj_proc::load_avg` and
//! `load_avgs` return a `Result`; each script that calls them says "unknown" in its output, records no figure, and never
//! takes the missing load for a quiet 0.
//!
//! The error path is forced, not waited for: `uptime` (the reader on macOS and Linux) is a stub that exits 1, first on PATH.
//! Every script goes through its real `wj run` process, because `wj check` does not see a `Result` used as its Ok value
//! across a package call.
//!
//! The scripts use packages from windjammer-ecosystem (`WJ_ECOSYSTEM`, or checked out at the repository root). Without it the
//! tests skip and say so, or fail when `WJ_REQUIRE_TOOLCHAINS` is set.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

/// What the stub makes `wj_proc` report: the text proves the script met the forced error, not some other one.
const REASON: &str = "`uptime` exited 1: uptime: planted failure";

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn ecosystem() -> Option<PathBuf> {
    let dir = match std::env::var("WJ_ECOSYSTEM") {
        Ok(d) if !d.is_empty() => PathBuf::from(d),
        _ => root().join("windjammer-ecosystem"),
    };
    if dir.join("packages").is_dir() {
        return Some(dir);
    }
    let require = std::env::var("WJ_REQUIRE_TOOLCHAINS").is_ok_and(|v| !v.is_empty() && v != "0");
    assert!(
        !require,
        "windjammer-ecosystem is not available (set WJ_ECOSYSTEM) and WJ_REQUIRE_TOOLCHAINS is set"
    );
    eprintln!("SKIPPED: windjammer-ecosystem is not available (set WJ_ECOSYSTEM)");
    None
}

fn write_program(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// Copies a recorded port case's input tree (`tests/py_ports/<case>/tree`: stand-in programs and sources) into `to`.
fn copy_case_tree(case: &str, to: &Path) {
    let from = root().join("tests/py_ports").join(case).join("tree");
    let ok = Command::new("cp")
        .arg("-R")
        .arg(from.join("."))
        .arg(to)
        .status()
        .unwrap()
        .success();
    assert!(ok, "cannot copy {}", from.display());
}

/// `wj run --interpret scripts/wj/<script>.wj -- args` in `cwd`, with the failing `uptime` (and the case's own `bin/`)
/// first on PATH: (exit code, stdout, stderr).
fn run(
    eco: &Path,
    work: &Path,
    cwd: &Path,
    script: &str,
    grants: &[String],
    args: &[&str],
) -> (i32, String, String) {
    write_program(
        &work.join("bin/uptime"),
        "#!/bin/sh\necho 'uptime: planted failure' >&2\nexit 1\n",
    );
    let path = format!(
        "{}:{}",
        work.join("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let w = work.display();
    let mut cmd = Command::new(WJ);
    cmd.args(["run", "--interpret"]);
    for g in [
        format!("fs.read={}/**", eco.display()),
        format!("fs.read={w}/**"),
        format!("fs.write={w}/**"),
    ]
    .iter()
    .chain(grants)
    {
        cmd.args(["--allow", g]);
    }
    let out = cmd
        .arg(root().join("scripts/wj").join(format!("{script}.wj")))
        .arg("--")
        .args(args)
        .env("PATH", path)
        .env("WJ_ECOSYSTEM", eco)
        .env("TMPDIR", work)
        .env_remove("CARGO_TARGET_DIR")
        .current_dir(cwd)
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// interp_vs_rust's own grants (its header lists them) and a run of the `sort_vec` workload.
fn run_interp_vs_rust(eco: &Path, work: &Path, extra: &[&str]) -> (i32, String, String) {
    let w = work.display().to_string();
    let grants: Vec<String> = [
        WJ,
        "cargo",
        "git",
        "uname",
        "hostname",
        &format!("{w}/bin/ivr_exe"),
    ]
    .iter()
    .map(|p| format!("process={p}"))
    .collect();
    let mut args = vec!["--wj", WJ, "--no-node", "--only", "sort_vec", "--work", &w];
    args.extend(extra);
    run(eco, work, &root(), "interp_vs_rust", &grants, &args)
}

fn read_json(path: &Path) -> serde_json::Value {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap()
}

#[test]
fn interp_vs_rust_smoke_run_finishes_and_records_no_load() {
    let Some(eco) = ecosystem() else { return };
    let work = Scratch::new("unreadable-load-ivr-smoke");
    let (code, out, err) = run_interp_vs_rust(&eco, work.path(), &["--smoke"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("load=unknown"), "{out}{err}");
    let doc = read_json(&work.join("interp-vs-rust.smoke.json"));
    assert!(
        doc["load_avg_start"].is_null() && doc["load_avg_end"].is_null(),
        "{doc}"
    );
    assert!(
        doc["load_error"].as_str().unwrap_or("").contains(REASON),
        "{doc}"
    );
}

/// A measurement on a machine that cannot show it was quiet is not a result: exit 1, only the `.invalid.json` file.
#[test]
fn interp_vs_rust_measurement_is_invalid_and_says_why() {
    let Some(eco) = ecosystem() else { return };
    let work = Scratch::new("unreadable-load-ivr-measure");
    let result = work.join("r.json");
    let (code, out, err) = run_interp_vs_rust(
        &eco,
        work.path(),
        &["--runs", "1", "--out", &result.display().to_string()],
    );
    assert_eq!(code, 1, "{out}{err}");
    assert!(
        err.contains("the machine load could not be read at start") && err.contains(REASON),
        "{out}{err}"
    );
    assert!(
        !result.exists(),
        "an invalid run wrote the results path:\n{out}{err}"
    );
    let doc = read_json(&work.join("r.invalid.json"));
    assert_eq!(doc["valid"], serde_json::Value::Bool(false), "{doc}");
}

#[test]
fn arena_bench_prints_unknown_and_finishes() {
    let Some(eco) = ecosystem() else { return };
    let work = Scratch::new("unreadable-load-arena");
    copy_case_tree("arena_bench/four-variants-agree", work.path());
    let wj = work.join("bin/wj").display().to_string();
    let (code, out, err) = run(
        &eco,
        work.path(),
        work.path(),
        "arena_bench",
        &[],
        &["--wj", &wj, "--runs", "1"],
    );
    assert_eq!(code, 0, "{out}{err}");
    for when in ["before", "after"] {
        assert!(
            out.lines()
                .any(|l| l.starts_with(&format!("load {when}: unknown (")) && l.contains(REASON)),
            "{out}{err}"
        );
    }
    assert!(
        out.contains("particles: arena vs fresh Vec per frame:"),
        "the comparison is missing:\n{out}{err}"
    );
}

/// The table is still printed, with a null load; `--write` refuses, so such a run never becomes the baseline.
#[test]
fn interp_bench_records_null_and_never_writes_the_baseline() {
    let Some(eco) = ecosystem() else { return };
    let work = Scratch::new("unreadable-load-interp-bench");
    copy_case_tree("interp_bench/write-baseline", work.path());
    let wj = work.join("bin/fakewj").display().to_string();
    let baseline = work.join("bench/interp/baseline.json");
    let before = std::fs::read_to_string(&baseline).unwrap();

    let (code, out, err) = run(&eco, work.path(), work.path(), "interp_bench", &[], &[&wj]);
    assert_eq!(code, 0, "{out}{err}");
    let doc: serde_json::Value =
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}:\n{out}{err}"));
    assert!(
        doc["load_avg_1m"].is_null() && doc["programs"]["alpha.wj"].is_object(),
        "{doc}"
    );
    assert!(
        doc["load_error"].as_str().unwrap_or("").contains(REASON),
        "{doc}"
    );

    let (code, out, err) = run(
        &eco,
        work.path(),
        work.path(),
        "interp_bench",
        &[],
        &[&wj, "--write"],
    );
    assert_eq!(code, 1, "{out}{err}");
    assert!(
        err.contains("not writing") && err.contains(REASON),
        "{out}{err}"
    );
    assert_eq!(
        std::fs::read_to_string(&baseline).unwrap(),
        before,
        "the baseline was rewritten"
    );
}

/// `--max-load 100000` accepts any figure, so only the unreadable load can make this run provisional (exit 3).
#[test]
fn bench_effects_overhead_is_provisional() {
    let Some(eco) = ecosystem() else { return };
    let work = Scratch::new("unreadable-load-effects");
    copy_case_tree("bench_effects_overhead/json-report", work.path());
    let wj = work.join("bin/fakewj").display().to_string();
    let args = [
        "--wj",
        &wj,
        "--runs",
        "1",
        "--max-load",
        "100000",
        "--json",
        "out.json",
    ];
    let (code, out, err) = run(
        &eco,
        work.path(),
        work.path(),
        "bench_effects_overhead",
        &[],
        &args,
    );
    assert_eq!(code, 3, "{out}{err}");
    assert!(
        out.contains("load average unknown -> unknown: PROVISIONAL") && out.contains(REASON),
        "{out}{err}"
    );
    let doc = read_json(&work.join("out.json"));
    assert_eq!(doc["valid"], serde_json::Value::Bool(false), "{doc}");
    assert!(
        doc["load_avg_1m_before"].is_null() && doc["load_avg_1m_after"].is_null(),
        "{doc}"
    );
}

/// The timed table of `port_gates --time` over one trivial case (`true` for both the port and the original).
#[test]
fn port_gates_timing_is_provisional() {
    let Some(eco) = ecosystem() else { return };
    let work = Scratch::new("unreadable-load-port-gates");
    let case = work.join("cases/port/case");
    std::fs::create_dir_all(&case).unwrap();
    std::fs::write(work.join("cases/ORIGIN"), "HEAD\n").unwrap();
    for f in ["cmd", "cmd.record"] {
        std::fs::write(case.join(f), "true\n").unwrap();
    }
    let cases = work.join("cases").display().to_string();
    let (code, out, err) = run(
        &eco,
        work.path(),
        &root(),
        "port_gates",
        &[],
        &["--wj", WJ, "--cases", &cases, "--time", "1"],
    );
    assert_eq!(code, 3, "{out}{err}");
    assert!(
        out.contains("load average at start: unknown;")
            && out.contains("load average at end: unknown"),
        "{out}{err}"
    );
    assert!(
        out.contains("PROVISIONAL: the load at start is unknown") && out.contains(REASON),
        "{out}{err}"
    );
}

/// dx_measure times whatever `wj` it is given; a program that does nothing keeps this about the load lines.
#[test]
fn dx_measure_prints_unknown_and_finishes() {
    let Some(eco) = ecosystem() else { return };
    let work = Scratch::new("unreadable-load-dx");
    let wj = work.join("bin/fakewj");
    write_program(&wj, "#!/bin/sh\nexit 0\n");
    let wj = wj.display().to_string();
    let (code, out, err) = run(
        &eco,
        work.path(),
        &root(),
        "dx_measure",
        &[],
        &[&wj, "--runs", "1"],
    );
    assert_eq!(code, 0, "{out}{err}");
    assert!(
        out.contains("load unknown (") && out.contains(REASON),
        "{out}{err}"
    );
    assert!(
        out.lines()
            .any(|l| l.starts_with("  load unknown (") && l.ends_with("at end")),
        "{out}{err}"
    );
}
