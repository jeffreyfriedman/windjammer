//! Functions that `std/*.wj` declares and only the interpreter had: a program that calls one ran under
//! `wj run --interpret` and failed under `wj build` with WJ0002. `wj run --verify` runs the program in both
//! engines and fails when either cannot run it or their output differs.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::process::{Command, Stdio};

/// The output of `wj run --verify` on `program`.
fn verified(name: &str, program: &str) -> String {
    let dir = Scratch::new(name);
    let file = dir.join("prog.wj");
    std::fs::write(&file, program).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", "--verify"])
        .arg(&file)
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(o.status.success(), "{out}\n{err}");
    out.into_owned()
}

#[test]
fn strings_repeat_replacen_and_char_count_run_in_both_engines() {
    let program = r#"use std::strings

fn main() {
    let word = "héé"
    println("${strings.char_count(word)} ${strings.len(word)} ${strings.char_count("")}")
    println("[${strings.repeat(word, 3)}] [${strings.repeat(word, 0)}] [${strings::repeat("", 5)}]")
    println(strings.replacen("a-b-c-d", "-", "+", 2))
    println(strings.replacen("a-b", "-", "+", 0))
    println(strings.replacen("ab", "", "|", 2))
    println("${word}${strings.replacen(word, "é", "e", 9)}")
    let width = strings.char_count(word) + 1
    println(strings.repeat("=", width))
}
"#;
    assert_eq!(verified("strings", program), "3 5 0\n[hééhééhéé] [] []\na+b+c-d\na-b\n|a|b\nhééhee\n====\n");
}

#[test]
fn fs_path_functions_run_in_both_engines() {
    let program = r#"use std::fs
use std::path

fn main() {
    for p in ["dir/sub/file.tar.gz", "file", ".hidden", "dir/", "..", "", "/", "/abs/x.txt"] {
        println("${p} ${path::file_name(p):?} ${fs.file_stem(p):?} ${fs.extension(p):?} ${fs.parent(p):?} ${fs.is_absolute(p)} ${fs.is_relative(p)}")
    }
    println("${path::join("dir", "file.txt")} ${path::join("dir", "/abs")} ${path::join("", "x")}")
    let name = path::file_name("a/b.txt") ?? "none"
    println(name)
    match fs.current_dir() {
        Ok(d) => println("${fs.is_absolute(d)} ${path::file_name(d) == path::file_name(path::join(d, ""))}"),
        Err(e) => println(e),
    }
}
"#;
    let text = |p: Option<&std::ffi::OsStr>| p.map(|x| x.to_string_lossy().into_owned());
    let mut expected = String::new();
    for p in ["dir/sub/file.tar.gz", "file", ".hidden", "dir/", "..", "", "/", "/abs/x.txt"] {
        let q = std::path::Path::new(p);
        let parent = text(q.parent().map(|x| x.as_os_str()));
        let (name, stem, ext) = (text(q.file_name()), text(q.file_stem()), text(q.extension()));
        expected += &format!("{p} {name:?} {stem:?} {ext:?} {parent:?} {} {}\n", q.is_absolute(), q.is_relative());
    }
    let join = |a: &str, b: &str| std::path::Path::new(a).join(b).to_string_lossy().into_owned();
    expected += &format!("{} {} {}\nb.txt\ntrue true\n", join("dir", "file.txt"), join("dir", "/abs"), join("", "x"));
    assert_eq!(verified("fs-paths", program), expected);
}

#[test]
fn a_case_insensitive_regex_and_a_json_string_are_the_same_in_both_engines() {
    let program = r#"use std::regex
use std::json

fn main() {
    match regex.compile_case_insensitive("he(l+)o") {
        Ok(re) => println("${regex.is_match_compiled(re, "say HeLLo")} ${regex.is_match_compiled(re, "help")}"),
        Err(e) => println(e),
    }
    println("${regex.compile_case_insensitive("(").is_err()}")
    match regex.compile("hello") {
        Ok(re) => println("${regex.is_match_compiled(re, "HELLO")}"),
        Err(e) => println(e),
    }
    let v = json.json_string("a \"quote\"\n")
    println(json.stringify(v) ?? "error")
}
"#;
    assert_eq!(verified("regex-json", program), "true false\ntrue\nfalse\n\"a \\\"quote\\\"\\n\"\n");
}

/// `join` and `file_name` have one spelling, `std::path`: the `std::fs` forms are gone and `wj check` says so.
#[test]
fn join_and_file_name_have_one_spelling_under_path() {
    for call in ["fs::join(\"a\", \"b\")", "fs.join(\"a\", \"b\")", "fs::file_name(\"a/b\")", "fs.file_name(\"a/b\")"] {
        let dir = Scratch::new("fs-join-gone");
        let file = dir.join("prog.wj");
        std::fs::write(&file, format!("use std::fs\n\nfn main() {{\n    println(\"${{{call}}}\")\n}}\n")).unwrap();
        let o = Command::new(env!("CARGO_BIN_EXE_wj")).arg("check").arg(&file).current_dir(dir.path()).stdin(Stdio::null()).output().unwrap();
        let t = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(!o.status.success() && t.contains("WJ0002"), "`{call}` must be refused with WJ0002:\n{t}");
    }
}
