//! `process::run(line)` and `process::run_with_output(..)` left std for one spelling, `process::run_with_args(program,
//! args)`. A tool script is not compiled by the suite, so a call that comes back with a merge would only fail when
//! somebody runs the script. This test reads every tracked `.wj` and `.md` file instead. `CHANGELOG.md` may name them.

use std::path::Path;
use std::process::Command;

/// True when `line` calls a removed name of `std::process` (`process::run(`, `process.run(`) or names `run_with_output`.
fn names_a_removed_call(line: &str) -> bool {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let calls = |name: &str| {
        line.match_indices(name)
            .any(|(at, _)| !line[..at].chars().next_back().is_some_and(is_word))
    };
    calls("process::run(") || calls("process.run(") || calls("run_with_output")
}

#[test]
fn no_tracked_script_or_doc_uses_a_removed_process_name() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    if !root.join(".git").exists() {
        return; // a source archive, not a checkout
    }
    let out = Command::new("git")
        .current_dir(root)
        .args(["ls-files", "-z", "--", "*.wj", "*.md"])
        .output()
        .expect("run git");
    assert!(out.status.success(), "git ls-files failed: {}", String::from_utf8_lossy(&out.stderr));
    let listed = String::from_utf8_lossy(&out.stdout);
    let mut read = 0;
    let mut found = Vec::new();
    for file in listed.split('\0').filter(|f| !f.is_empty() && *f != "CHANGELOG.md") {
        let Ok(text) = std::fs::read(root.join(file)) else {
            continue; // deleted in the working tree
        };
        read += 1;
        for (n, line) in String::from_utf8_lossy(&text).lines().enumerate() {
            if names_a_removed_call(line) {
                found.push(format!("{file}:{}: {}", n + 1, line.trim()));
            }
        }
    }
    assert!(read > 1000, "only {read} files read, so the list of tracked files is wrong");
    assert!(
        found.is_empty(),
        "{} use(s) of a name std::process no longer has; call process::run_with_args(program, args), with \
         (\"sh\", [\"-c\", line]) for a shell line, and check `status`:\n{}",
        found.len(),
        found.join("\n")
    );
}

#[test]
fn the_check_sees_each_removed_form_and_nothing_else() {
    for old in [
        "    match process::run(cmd) {",
        "let v = (process.run(cmd) ?? \"\").trim()",
        "    match std::process::run(line) {",
        "match process.run_with_output(\"sh\", [\"-c\", c]) {",
        "use std::process::run_with_output",
    ] {
        assert!(names_a_removed_call(old), "{old}");
    }
    for fine in [
        "match process::run_with_args(\"sh\", [\"-c\", line]) {",
        "process::command(\"ls\", []).cwd(dir).run()",
        "r = subprocess.run(cmd, capture_output=True)",
        "fn my_run_with_output() {",
    ] {
        assert!(!names_a_removed_call(fine), "{fine}");
    }
}
