//! A capped `wj` exports `CARGO_BUILD_JOBS` to every cargo it spawns (src/toolchain/jobs.rs).
//!
//! A fake `cargo` on PATH records the variable it sees. The build runs with a test job cap and no
//! `CARGO_BUILD_JOBS`; the recorded value is the share of the cores, and an explicit value wins.
#![cfg(unix)]

use std::process::Command;

fn cores() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get())
}

/// Runs `wj build` against a fake cargo; returns what the fake saw in `CARGO_BUILD_JOBS` (`unset` when absent).
fn jobs_seen_by_cargo(envs: &[(&str, &str)], remove: &[&str]) -> String {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let cargo = bin.join("cargo");
    std::fs::write(&cargo, format!("#!/bin/sh\nprintf %s \"${{CARGO_BUILD_JOBS-unset}}\" >\"{}/seen\"\nexit 0\n", root.display())).unwrap();
    std::fs::set_permissions(&cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let src = root.join("app/main.wj");
    std::fs::create_dir_all(src.parent().unwrap()).unwrap();
    std::fs::write(&src, "fn main() {\n    println(\"x\")\n}\n").unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_wj"));
    c.args(["build", "--no-lint", "-o"])
        .arg(root.join("out"))
        .arg(&src)
        .env("WJ_CARGO_TARGET_ROOT", root.join("cache"))
        .env("PATH", &path)
        .env_remove("WJ_TEST_JOBS")
        .env_remove("WJ_PARENT_JOBS")
        .env_remove("CARGO_BUILD_JOBS");
    for k in remove {
        c.env_remove(k);
    }
    for (k, v) in envs {
        c.env(k, v);
    }
    let out = c.output().unwrap();
    std::fs::read_to_string(root.join("seen")).unwrap_or_else(|_| {
        panic!("the fake cargo never ran:\n{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
    })
}

#[test]
fn a_capped_wj_gives_its_cargo_a_share_of_the_cores() {
    let seen = jobs_seen_by_cargo(&[("WJ_TEST_JOBS", "2")], &[]);
    assert_eq!(seen, (cores() / 2).max(1).to_string());
}

#[test]
fn a_nested_wj_gives_its_cargo_a_share_of_the_cores() {
    let seen = jobs_seen_by_cargo(&[("WJ_PARENT_JOBS", "2")], &[]);
    assert_eq!(seen, (cores() / 2).max(1).to_string());
}

#[test]
fn an_explicit_cargo_build_jobs_wins() {
    let seen = jobs_seen_by_cargo(&[("WJ_TEST_JOBS", "2"), ("CARGO_BUILD_JOBS", "3")], &[]);
    assert_eq!(seen, "3");
}

#[test]
fn an_uncapped_wj_leaves_cargo_alone() {
    assert_eq!(jobs_seen_by_cargo(&[], &[]), "unset");
}
