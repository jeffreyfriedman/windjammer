//! `extern fn` under `wj run` must not invoke cargo unless the project's own Rust exports the symbol (interpreter-first
//! policy). (`wj test --interpret` never builds the bridge, so it has no test here.)
//!
//! A fake `cargo` first on PATH records every call and fails. The program declares an `extern fn` that the
//! process's C library serves (`abs`), in a project that also holds a hand-written `.rs` file; today the
//! host bridge is built for that file, which runs cargo.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn text(o: &Output) -> String {
    format!("status {:?}\n--- stdout\n{}\n--- stderr\n{}", o.status.code(), String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn write(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

fn project(dir: &Path) {
    write(&dir.join("wj.toml"), "[package]\nname = \"nocargo\"\nversion = \"0.1.0\"\n\n[capabilities]\nffi = [\"abs\"]\n");
    write(&dir.join("helper.rs"), "pub fn unused() -> i32 { 1 }\n");
    write(
        &dir.join("src/main.wj"),
        "extern fn abs(x: i32) -> i32\n\nfn main() {\n    println(\"${abs(-7)}\")\n}\n\n@test\nfn abs_is_seven() {\n    assert_eq(abs(-7), 7)\n}\n",
    );
}

/// Run `wj args` with a fake cargo first on PATH; returns the output and the recorded cargo calls.
fn run(dir: &Path, args: &[&str], real_cargo: Option<&str>) -> (Output, String) {
    let bin = dir.join("fakebin");
    let log = dir.join("cargo-calls.log");
    let fake = bin.join("cargo");
    let tail = real_cargo.map(|r| format!("exec {r:?} \"$@\"\n")).unwrap_or_else(|| "exit 1\n".to_string());
    write(&fake, &format!("#!/bin/sh\necho \"$@\" >> {:?}\n{tail}", log.display().to_string()));
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let cache = dir.join("cache");
    // HOME is overridden below, so pin the toolchain homes from the parent
    // env (or the parent HOME) or the rustup shim cannot choose a cargo.
    let parent_home = std::env::var("HOME").unwrap_or_default();
    let rustup_home = std::env::var("RUSTUP_HOME").unwrap_or_else(|_| format!("{parent_home}/.rustup"));
    let cargo_home = std::env::var("CARGO_HOME").unwrap_or_else(|_| format!("{parent_home}/.cargo"));
    let o = Command::new(WJ)
        .args(args)
        .current_dir(dir)
        .env("PATH", path)
        .env("XDG_CACHE_HOME", &cache)
        .env("RUSTUP_HOME", rustup_home)
        .env("CARGO_HOME", cargo_home)
        .env("HOME", dir)
        .env_remove("WJ_CARGO_TARGET_ROOT")
        .env_remove("WJ_USE_LOCAL_TARGET")
        .env_remove("WJ_CAPS")
        .env_remove("WJ_AGENT")
        .output()
        .unwrap();
    (o, std::fs::read_to_string(&log).unwrap_or_default())
}

#[test]
fn run_extern_fn_does_not_invoke_cargo() {
    let tmp = tempfile::TempDir::new().unwrap();
    project(tmp.path());
    let (o, calls) = run(tmp.path(), &["run", "src/main.wj"], None);
    assert!(calls.is_empty(), "wj run invoked cargo: {calls}\n{}", text(&o));
    assert!(o.status.success(), "{}", text(&o));
    assert!(String::from_utf8_lossy(&o.stdout).contains('7'), "{}", text(&o));
}

/// One libc extern and one project extern in the same program: the bridge is built for the project symbol only.
/// Without the libc filter the bridge covers `abs` too, so the reported list differs and this test fails.
#[test]
fn bridge_covers_only_the_project_symbols() {
    let real = Command::new("sh").args(["-c", "command -v cargo"]).output().unwrap();
    let real = String::from_utf8_lossy(&real.stdout).trim().to_string();
    assert!(!real.is_empty(), "no cargo on PATH to build the bridge with");
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = tmp.path();
    write(&dir.join("wj.toml"), "[package]\nname = \"nocargo\"\nversion = \"0.1.0\"\n\n[capabilities]\nffi = [\"abs\", \"nc_twice\"]\n");
    write(&dir.join("helper.rs"), "#[no_mangle]\npub extern \"C\" fn nc_twice(x: i64) -> i64 {\n    x * 2\n}\n");
    write(&dir.join("src/main.wj"), "extern fn abs(x: i32) -> i32\nextern fn nc_twice(x: i64) -> i64\n\nfn main() {\n    println(\"${abs(-7)} ${nc_twice(21)}\")\n}\n");
    let (o, calls) = run(dir, &["run", "src/main.wj"], Some(&real));
    assert!(o.status.success(), "{}", text(&o));
    assert!(!calls.is_empty(), "nc_twice needs the bridge\n{}", text(&o));
    assert!(String::from_utf8_lossy(&o.stdout).contains("7 42"), "{}", text(&o));
    let err = String::from_utf8_lossy(&o.stderr).to_string();
    assert_eq!(err.matches("wj: native bridge built for: nc_twice\n").count(), 1, "{}", text(&o));
}

/// A project whose `extern fn` is implemented in its own Rust needs the bridge: the cold run builds it (one cargo
/// run, reported on one line), the warm run reuses the cache and records zero cargo calls.
#[test]
fn project_rust_extern_fn_builds_the_bridge_once() {
    let real = Command::new("sh").args(["-c", "command -v cargo"]).output().unwrap();
    let real = String::from_utf8_lossy(&real.stdout).trim().to_string();
    assert!(!real.is_empty(), "no cargo on PATH to build the bridge with");
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = tmp.path();
    write(&dir.join("wj.toml"), "[package]\nname = \"nocargo\"\nversion = \"0.1.0\"\n\n[capabilities]\nffi = [\"nc_twice\"]\n");
    write(&dir.join("helper.rs"), "#[no_mangle]\npub extern \"C\" fn nc_twice(x: i64) -> i64 {\n    x * 2\n}\n");
    write(&dir.join("src/main.wj"), "extern fn nc_twice(x: i64) -> i64\n\nfn main() {\n    println(\"${nc_twice(21)}\")\n}\n");
    let (cold, cold_calls) = run(dir, &["run", "src/main.wj"], Some(&real));
    assert!(cold.status.success(), "{}", text(&cold));
    assert!(String::from_utf8_lossy(&cold.stdout).contains("42"), "{}", text(&cold));
    assert!(!cold_calls.is_empty(), "the cold run should have built the bridge\n{}", text(&cold));
    let err = String::from_utf8_lossy(&cold.stderr).to_string();
    assert_eq!(err.matches("wj: native bridge built for: nc_twice").count(), 1, "{}", text(&cold));
    std::fs::remove_file(dir.join("cargo-calls.log")).unwrap();
    let (warm, warm_calls) = run(dir, &["run", "src/main.wj"], Some(&real));
    assert!(warm.status.success(), "{}", text(&warm));
    assert!(warm_calls.is_empty(), "the warm run invoked cargo: {warm_calls}\n{}", text(&warm));
    assert!(!String::from_utf8_lossy(&warm.stderr).contains("wj: native bridge built"), "{}", text(&warm));
}

/// The other branch of the libc filter: a project `.rs` file that defines `abs` itself wins over libc, so the
/// bridge is built (and the project's `abs` runs, not libc's). `rust` is the project's helper source.
fn project_abs_wins(rust: &str) {
    let real = Command::new("sh").args(["-c", "command -v cargo"]).output().unwrap();
    let real = String::from_utf8_lossy(&real.stdout).trim().to_string();
    assert!(!real.is_empty(), "no cargo on PATH to build the bridge with");
    let tmp = tempfile::TempDir::new().unwrap();
    let dir = tmp.path();
    write(&dir.join("wj.toml"), "[package]\nname = \"nocargo\"\nversion = \"0.1.0\"\n\n[capabilities]\nffi = [\"abs\"]\n");
    write(&dir.join("helper.rs"), rust);
    write(&dir.join("src/main.wj"), "extern fn abs(x: i32) -> i32\n\nfn main() {\n    println(\"${abs(-7)}\")\n}\n");
    let (o, calls) = run(dir, &["run", "src/main.wj"], Some(&real));
    assert!(o.status.success(), "{}", text(&o));
    assert!(!calls.is_empty(), "the project's abs should force the bridge\n{}", text(&o));
    assert!(String::from_utf8_lossy(&o.stdout).contains("1000"), "{}", text(&o));
    assert!(String::from_utf8_lossy(&o.stderr).contains("wj: native bridge built for: abs"), "{}", text(&o));
}

#[test]
fn project_symbol_wins_over_libc() {
    project_abs_wins("#[no_mangle]\npub extern \"C\" fn abs(_x: i32) -> i32 {\n    1000\n}\n");
}

/// `#[no_mangle]` on an associated fn exports the symbol too.
#[test]
fn project_impl_method_symbol_wins_over_libc() {
    project_abs_wins("pub struct S;\nimpl S {\n    #[no_mangle]\n    pub extern \"C\" fn abs(_x: i32) -> i32 {\n        1000\n    }\n}\n");
}

/// `cfg_attr` that applies `no_mangle` counts as exported (the predicate is not evaluated: the safe side).
#[test]
fn project_cfg_attr_symbol_wins_over_libc() {
    project_abs_wins("#[cfg_attr(all(), no_mangle)]\npub extern \"C\" fn abs(_x: i32) -> i32 {\n    1000\n}\n");
}

/// Must-fail: with the libc filter switched off (`WJ_MUTANT=extern-libc-filter`, any build) the bridge is built for
/// `abs` again, so cargo is invoked. The no-cargo test above holds cargo out; this shows they would notice the filter
/// going missing (the never-merged probe branch did this by reverting the fix).
#[test]
fn the_no_cargo_gate_notices_the_libc_filter_missing() {
    let tmp = tempfile::TempDir::new().unwrap();
    project(tmp.path());
    let (healthy, healthy_calls) = run(tmp.path(), &["run", "src/main.wj"], None);
    assert!(healthy_calls.is_empty() && healthy.status.success(), "{}", text(&healthy));
    let bin = tmp.path().join("fakebin");
    let log = tmp.path().join("cargo-calls.log");
    let _ = std::fs::remove_file(&log);
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
    let o = Command::new(WJ)
        .args(["run", "src/main.wj"])
        .current_dir(tmp.path())
        .env("PATH", path)
        .env("XDG_CACHE_HOME", tmp.path().join("cache"))
        .env("HOME", tmp.path())
        .env("WJ_MUTANT", "extern-libc-filter")
        .env_remove("WJ_CARGO_TARGET_ROOT")
        .env_remove("WJ_USE_LOCAL_TARGET")
        .env_remove("WJ_CAPS")
        .env_remove("WJ_AGENT")
        .output()
        .unwrap();
    let calls = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(!calls.is_empty(), "the filter was off but cargo was not invoked; the gate cannot see the fix:\n{}", text(&o));
}
