//! `use krate::module::*` supplies the members of `module`, never `krate` itself. Resolving the glob's own first
//! segment through the glob made the path `krate::module::krate::module`, and a call through it was reported as
//! a call into `krate::module::krate::module::Item::f`.

use std::process::Command;

#[test]
fn a_call_through_a_glob_of_a_crate_module_names_the_path_once() {
    let tmp = tempfile::TempDir::new().unwrap();
    let main = tmp.path().join("main.wj");
    std::fs::write(
        &main,
        "use windjammer_runtime::test::*\n\nfn main() {\n    let c = Color::rgba(0.5, 0.5, 0.5, 1.0)\n    println(\"{}\", c.r)\n}\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--interpret", "--no-lint", main.to_str().unwrap()])
        .current_dir(tmp.path())
        .output()
        .expect("wj run");
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(
        !text.contains("windjammer_runtime::test::windjammer_runtime"),
        "the glob's own head was joined onto its path:\n{text}"
    );
}
