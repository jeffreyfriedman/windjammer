//! `"call " + http::HttpMethod::GET` is `call GET` interpreted and compiled: the std enum has one text form, `to_string`,
//! the same as the runtime crate's `Display`.

use std::process::Command;

const MAIN: &str = "use std::http\n\nfn main() {\n    let m = http::HttpMethod::GET\n    println(\"call \" + m)\n    println(m + \" /x\")\n    let method = m + \"\"\n    println(\"${method == \\\"GET\\\"}\")\n}\n";

fn run(engine: &str) {
    let tmp = tempfile::TempDir::new().unwrap();
    std::fs::write(tmp.path().join("main.wj"), MAIN).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_wj")).args(["run", engine, "--no-lint", "main.wj"]).current_dir(tmp.path()).output().expect("wj run");
    let text = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{text}");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert_eq!(stdout.lines().collect::<Vec<_>>(), ["call GET", "GET /x", "true"], "{text}");
}

#[test]
fn a_string_plus_the_std_http_method_interpreted() {
    run("--interpret");
}

#[test]
fn a_string_plus_the_std_http_method_compiled() {
    run("--compiled");
}
