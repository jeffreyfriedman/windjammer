#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "codegen_tests",
    feature = "integration_tests",
))]

//! Trailing `match` with `Err(e) => Err(e)` inside `if` must compile as function return.

//! A `match` with `Err(e) => Err(e)` at the end of an `if` without `else` (`parse_command`'s `edit` branch) is refused
//! until the program says `return` or `let _ =` (D187). The compiled build used to turn it into `return match`, while
//! the interpreter threw the value away and went on: one program, two results.

#[path = "common/scratch.rs"]
mod scratch;

const PARSE_EDIT: &str = r#"fn parse_id(token: string) -> Result<int, string> {
    if token == "" {
        return Err("empty id")
    }
    Ok(1)
}

/// `wj-todo-cli` `parse_command` `edit` branch class: trailing `match` inside `if` must return.
pub fn parse_edit_branch(args: Vec<string>) -> Result<int, string> {
    if args.len() == 0 {
        return Err("usage")
    }
    let verb = args[0]
    if verb == "edit" {
        if args.len() < 3 {
            return Err("usage: edit <id> <title>")
        }
        match parse_id(args[1]) {
            Ok(id) => Ok(id),
            Err(e) => Err(e),
        }
    }
    Err("unknown verb")
}
"#;
const MAIN: &str = r#"
fn main() {
    match parse_edit_branch(["edit", "1", "title"]) {
        Ok(id) => println("id ${id}"),
        Err(e) => println("error ${e}"),
    }
}
"#;

fn wj(program: &str, tag: &str, args: &[&str]) -> (bool, String) {
    let dir = scratch::Scratch::new(tag);
    std::fs::write(dir.join("main.wj"), program).unwrap();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(args)
        .arg("main.wj")
        .current_dir(dir.path())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    (o.status.success(), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

#[test]
fn if_block_match_err_arm_is_refused_by_every_command() {
    let program = format!("{PARSE_EDIT}{MAIN}");
    for (tag, args) in [("check", &["check"][..]), ("interpret", &["run", "--interpret"]), ("compiled", &["run", "--compiled"]), ("build", &["build", "--no-cargo", "-o", "out"])] {
        let (ok, text) = wj(&program, tag, args);
        assert!(!ok && text.contains("WJ0003"), "`wj {}` accepted a lost `match` value:\n{text}", args.join(" "));
        assert!(text.contains("write `return match ..`") && text.contains("write `let _ = match ..`"), "{text}");
        assert!(!text.contains("id 1") && !text.contains("error unknown verb"), "the program ran:\n{text}");
    }
}

#[test]
fn if_block_match_err_arm_rewritten_runs_the_same_in_both_engines() {
    let program = format!("{PARSE_EDIT}{MAIN}");
    for (word, expect) in [("return ", "id 1"), ("let _ = ", "error unknown verb")] {
        let rewritten = program.replacen("        match parse_id", &format!("        {word}match parse_id"), 1);
        let (ok, text) = wj(&rewritten, "rewritten", &["run", "--verify"]);
        assert!(ok && text.contains(expect), "{word}:\n{text}");
    }
}
