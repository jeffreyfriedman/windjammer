//! A function a file declares is the callee of its bare calls: a same-named function of another module
//! (`domain::shapes::clamp_u8(float)`) never supplies the formals, so `clamp_u8(3)` stays an int call.
//! The compiled program must build and print what the interpreter prints, in either module order.

use std::path::{Path, PathBuf};
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let dest = to.join(e.file_name());
        if e.path().is_dir() {
            copy_dir(&e.path(), &dest);
        } else {
            std::fs::copy(e.path(), dest).unwrap();
        }
    }
}

fn fixture(tag: &str, mod_order: Option<&str>) -> PathBuf {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/homonym_sig_by_module");
    let dir = std::env::temp_dir().join(format!("wj-homonym-sig-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(&src, &dir);
    if let Some(order) = mod_order {
        std::fs::write(dir.join("src/domain/mod.wj"), order).unwrap();
    }
    dir
}

fn check(dir: &Path) {
    let main = dir.join("src/main.wj");
    let interp = Command::new(WJ).arg("run").arg(&main).current_dir(dir).output().unwrap();
    assert!(interp.status.success(), "interpreter: {}", String::from_utf8_lossy(&interp.stderr));
    let out = dir.join("out");
    let build = Command::new(WJ).args(["build", "--release"]).arg(&main).arg("-o").arg(&out).current_dir(dir).output().unwrap();
    let log = String::from_utf8_lossy(&build.stderr).to_string() + &String::from_utf8_lossy(&build.stdout);
    assert!(build.status.success(), "compiled build failed:\n{log}");
    let bin = out.join("target/release/repro");
    let bin = if bin.exists() { bin } else { out.join("repro") };
    let run = Command::new(&bin).output().unwrap_or_else(|e| panic!("run {}: {e}", bin.display()));
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), String::from_utf8_lossy(&interp.stdout).trim());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn local_fn_beats_same_named_fn_of_another_module() {
    check(&fixture("fwd", None));
}

#[test]
fn local_fn_beats_homonym_with_modules_in_reverse_order() {
    check(&fixture("rev", Some("pub mod shapes\npub mod bytebuf\npub mod gates\n")));
}
