//! `wj check` on a project whose path dependencies are missing prints the missing-dependency message, then one
//! finding per missing package (not one WJ0044 per call into it). A resolved extern with no declared effects is
//! still a WJ0044 of its own: the suppression is for the packages that are not there, nothing else.
//!
//! Must-fail: remove the filter in `check::effects::run` (the `missing_configurable_crates` branch) and
//! `a_missing_package_is_one_finding_not_one_per_call` goes red, because every call into a package is a WJ0044 again.

use std::path::Path;
use std::process::{Command, Output};

const WJ: &str = env!("CARGO_BIN_EXE_wj");
const VAR: &str = "WJ_MISSING_DEPS_CHECKOUT";
const PACKAGES: [&str; 3] = ["pkg_a", "pkg_b", "pkg_c"];

fn write(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

/// A project that depends on three packages under `${VAR}`, which is set to a folder that does not exist, and calls
/// into each of them from four functions.
fn project(dir: &Path) {
    let deps: String = PACKAGES.iter().map(|p| format!("{p} = {{ path = \"${{{VAR}}}/{p}\" }}\n")).collect();
    write(&dir.join("wj.toml"), &format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\n{deps}"));
    let mut src = String::new();
    for p in PACKAGES {
        src.push_str(&format!("use {p}::f\n"));
    }
    for i in 0..4 {
        src.push_str(&format!("\nfn caller{i}() -> int {{\n"));
        for p in PACKAGES {
            src.push_str(&format!("    let a{p} = {p}::f({i})\n"));
        }
        src.push_str("    0\n}\n");
    }
    src.push_str("\nfn main() {\n    println(\"${caller0() + caller1() + caller2() + caller3()}\")\n}\n");
    write(&dir.join("src/main.wj"), &src);
}

fn check(dir: &Path, missing: &Path) -> Output {
    Command::new(WJ).arg("check").current_dir(dir).env(VAR, missing).env("NO_COLOR", "1").env_remove("WJ_CAPS").output().unwrap()
}

fn all(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

#[test]
fn a_missing_package_is_one_finding_not_one_per_call() {
    let tmp = tempfile::tempdir().unwrap();
    project(tmp.path());
    let out = check(tmp.path(), &tmp.path().join("no-such-checkout"));
    let text = all(&out);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("3 dependencies are missing"), "the missing-dependency message is printed first\n{text}");
    for p in PACKAGES {
        assert!(text.contains(&format!("calls into package `{p}` cannot be checked")), "one finding names {p}\n{text}");
    }
    let wj0044 = text.matches("WJ0044").count();
    assert!(wj0044 <= PACKAGES.len(), "{wj0044} WJ0044 findings for {} missing packages and 12 calls (at most one per package)\n{text}", PACKAGES.len());
    assert!(!text.contains("has no declared effects"), "a call into a missing package is not reported as an undeclared extern\n{text}");
}

#[test]
fn an_extern_that_resolved_is_still_a_wj0044() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    write(&d.join("wj.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n");
    write(&d.join("src/main.wj"), "extern fn host_thing(x: int) -> int\n\nfn main() {\n    println(\"${host_thing(1)}\")\n}\n");
    let text = all(&check(d, &d.join("unused")));
    assert!(text.contains("WJ0044") && text.contains("host_thing"), "an extern with no declared effects is still refused\n{text}");
}
