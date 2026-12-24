//! Functions that `std/*.wj` declares and only the interpreter had: a program that calls one ran under
//! `wj run --interpret` and failed under `wj build` with WJ0002. `wj run --verify` runs the program in both
//! engines and fails when either cannot run it or their output differs.

#[path = "common/mutant.rs"]
mod mutant;
#[path = "common/scratch.rs"]
mod scratch;
use mutant::Arm;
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

/// `wj run <engine>` on `program`: whether it succeeded, its standard output and its standard error.
fn run(engine: &str, program: &str) -> (bool, String, String) {
    let dir = Scratch::new("std-gaps");
    let file = dir.join("prog.wj");
    std::fs::write(&file, program).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_wj"))
        .args(["run", engine, "--allow", "env.read=RUST_LOG"])
        .arg(&file)
        .current_dir(dir.path())
        .env_remove("RUST_LOG")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let text = |b: &[u8]| String::from_utf8_lossy(b).replace("\r\n", "\n");
    (o.status.success(), text(&o.stdout), text(&o.stderr))
}

/// The log lines of `program` under `wj run <engine>`, without their time stamps.
fn log_lines(engine: &str, program: &str) -> Vec<String> {
    let (ok, out, err) = run(engine, program);
    assert!(ok, "{engine}: {err}");
    assert_eq!(out, "false false\ntrue true true false false\n", "{engine}");
    err.lines().filter(|l| l.contains("log_mod]")).map(|l| l.split_once('Z').map_or(l, |(_, rest)| rest).to_string()).collect()
}

#[test]
fn log_with_context_and_the_level_checks_are_the_same_in_both_engines() {
    let program = r#"use std::log

fn main() {
    println("${log.error_enabled()} ${log.info_enabled()}")
    log.error_with("before init", "k", "v")
    log.init_with_level(log::LogLevel::Info)
    println("${log.error_enabled()} ${log.warn_enabled()} ${log.info_enabled()} ${log.debug_enabled()} ${log.trace_enabled()}")
    log.error_with("failed", "code", "7")
    log.warn_with("slow", "ms", "80")
    log.info_with("started", "port", "3000")
    log.debug_with("hidden", "k", "v")
    log.trace_with("hidden", "k", "v")
}
"#;
    let interpreted = log_lines("--interpret", program);
    let line = |level: &str, text: &str| format!(" {level:<5} windjammer_runtime::log_mod] {text}");
    assert_eq!(interpreted, [line("ERROR", "failed code=7"), line("WARN", "slow ms=80"), line("INFO", "started port=3000")]);
    assert_eq!(log_lines("--compiled", program), interpreted);
}

/// The values themselves differ from run to run, so each line states what holds for every one of them.
#[test]
fn random_values_keep_their_limits_in_both_engines() {
    let program = r#"use std::random

fn main() {
    let mut low = false
    let mut high = false
    for _ in 0..200 {
        let n = random.range_inclusive(1, 3)
        assert(n >= 1 && n <= 3)
        low = low || n == 1
        high = high || n == 3
    }
    println("${low} ${high} ${random.range_inclusive(5, 5)}")
    println("${random.bool_with_probability(0.0)} ${random.bool_with_probability(1.0)} ${random.bool_with_probability(7.5)}")
    let id = random.alphanumeric(400)
    println("${id.len()} ${id.chars().all(|c| c.is_ascii_alphanumeric())} ${random.alphanumeric(0) == ""}")
    let text = random.ascii(400)
    println("${text.len()} ${text.chars().all(|c| c >= ' ' && c <= '~')}")
    println("${random.bytes(16).len()}")
    let mut all = random.sample(vec![1, 2, 3, 4], 9)
    all.sort()
    println("${all:?} ${random.sample(vec![1, 2, 3, 4], 2).len()} ${random.sample(vec![1, 2, 3, 4], -1).len()}")
}
"#;
    assert_eq!(verified("random", program), "true true 5\nfalse true true\n400 true true\n400 true\n16\n[1, 2, 3, 4] 2 0\n");
}

#[test]
fn a_nan_probability_is_never_true_and_does_not_panic_in_both_engines() {
    let program = r#"use std::random

fn main() {
    let nan = 0.0 / 0.0
    println("${random.bool_with_probability(nan)} ${random.bool_with_probability(-nan)}")
    let n = 5
    println("${random.alphanumeric(n).len()} ${random.ascii(n).len()} ${random.bytes(n).len()}")
}
"#;
    assert_eq!(verified("random-nan", program), "false false\n5 5 5\n");
}

#[test]
fn a_seeded_generator_gives_the_same_values_in_both_engines() {
    let program = r#"use std::random

fn main() {
    let rng = random.seeded(42)
    println("${rng.range(0, 1000)} ${rng.range(0, 1000)} ${rng.range(-5, 5)}")
    println("${rng.shuffle(vec![1, 2, 3, 4, 5]):?}")
    let again = random.seeded(42)
    let same = random.seeded(42)
    println("${again.range(0, 1000) == same.range(0, 1000)}")
}
"#;
    let out = verified("random-seeded", program);
    assert!(out.ends_with("\ntrue\n"), "{out}");
}

#[test]
fn math_functions_give_the_same_values_in_both_engines() {
    let program = r#"use std::math

fn main() {
    let inf = math.ln(0.0)
    let pinf = math.exp(1.0e300)
    let nan = math.ln(-1.0)
    for x in [0.0, -0.0, 0.5, 1.0, -0.75, 2.5, -8.0, 1.0e300, pinf, inf, nan] {
        println("${x}")
        println("${math.cbrt(x)} ${math.trunc(x)} ${math.asin(x)} ${math.acos(x)}")
        println("${math.atan(x)} ${math.sinh(x)} ${math.cosh(x)} ${math.tanh(x)}")
        println("${math.exp(x)} ${math.exp2(x)} ${math.ln(x)} ${math.log2(x)}")
        println("${math.log10(x)} ${math.signum(x)} ${math.to_radians(x)} ${math.to_degrees(x)}")
        println("${math.pow(x, 2.0)} ${math.atan2(x, 3.0)} ${math.hypot(x, 4.0)} ${math.log(x, 3.0)}")
        println("${math.copysign(x, -1.0)} ${math.fma(x, 2.0, 0.1)} ${math.clamp_f64(x, -1.0, 1.0)}")
    }
    println("${math.clamp_i64(15, 0, 10)} ${math.clamp_i64(-5, 0, 10)} ${math::clamp_i64(7, 0, 10)}")
    for x in [1.0, inf, nan] {
        println("${math.is_nan(x)} ${math.is_infinite(x)} ${math.is_finite(x)}")
    }
}
"#;
    let mut expected = String::new();
    for x in [0.0_f64, -0.0, 0.5, 1.0, -0.75, 2.5, -8.0, 1.0e300, f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
        expected += &format!("{x}\n");
        expected += &format!("{} {} {} {}\n", x.cbrt(), x.trunc(), x.asin(), x.acos());
        expected += &format!("{} {} {} {}\n", x.atan(), x.sinh(), x.cosh(), x.tanh());
        expected += &format!("{} {} {} {}\n", x.exp(), x.exp2(), x.ln(), x.log2());
        expected += &format!("{} {} {} {}\n", x.log10(), x.signum(), x.to_radians(), x.to_degrees());
        expected += &format!("{} {} {} {}\n", x.powf(2.0), x.atan2(3.0), x.hypot(4.0), x.ln() / 3.0_f64.ln());
        expected += &format!("{} {} {}\n", x.copysign(-1.0), x.mul_add(2.0, 0.1), x.clamp(-1.0, 1.0));
    }
    expected += "10 0 7\nfalse false true\nfalse true false\ntrue false false\n";
    assert_eq!(verified("math", program), expected);
}

/// `program` under `wj run <engine>` with `arm`'s mutant (if any): the exit status and stderr.
fn status_and_stderr(engine: &str, program: &str, arm: Arm) -> (Option<i32>, String) {
    let dir = Scratch::new("std-gaps-panic");
    let file = dir.join("prog.wj");
    std::fs::write(&file, program).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_wj"));
    c.args(["run", engine]).arg(&file).current_dir(dir.path()).stdin(Stdio::null());
    let o = arm.apply(&mut c).output().unwrap();
    (o.status.code(), String::from_utf8_lossy(&o.stderr).replace("\r\n", "\n"))
}

/// The panic message lines of `err`, from `min > max` on.
fn clamp_messages(err: &str) -> Vec<String> {
    err.lines().filter_map(|l| l.find("min > max").map(|i| l[i..].trim_end().to_string())).collect()
}

const CLAMP_PANICS: [&str; 4] = ["clamp_f64(1.0, 3.0, 2.0)", "clamp_i64(1, 3, 2)", "clamp_f64(1.0, math.ln(-1.0), 2.0)", "clamp_f64(1.0, 0.0, math.ln(-1.0))"];

fn clamp_program(call: &str) -> String {
    format!("use std::math\n\nfn main() {{\n    println(\"${{math.{call}}}\")\n}}\n")
}

/// A lower limit above the upper one, or a NaN limit, is the program's panic, not a crash of the interpreter, and both
/// engines end the same way: exit status 101 and the same message, printed once. The message comes from one shared
/// body (`math_core`), which panics; the interpreter turns a Rust panic inside a native into the program's panic.
#[test]
fn clamp_with_crossed_limits_panics_in_both_engines() {
    for call in CLAMP_PANICS {
        let program = clamp_program(call);
        let mut messages = Vec::new();
        for engine in ["--interpret", "--compiled"] {
            let (code, err) = status_and_stderr(engine, &program, Arm::NONE);
            assert_eq!(code, Some(101), "{engine} {call}: {err}");
            assert!(!err.contains("crashed"), "{engine} {call}: {err}");
            let found = clamp_messages(&err);
            assert_eq!(found.len(), 1, "{engine} {call}: the message must print exactly once:\n{err}");
            messages.push(found[0].clone());
        }
        assert_eq!(messages[0], messages[1], "{call}: the engines word the panic differently");
    }
}

/// Debug builds only (release builds ignore the mutant): with the native boundary's `catch_unwind` left out
/// (`nativecatch`), the same panic crashes the interpreter thread. The boundary is what makes it the program's panic.
#[test]
#[cfg(debug_assertions)]
fn without_the_native_boundary_a_panicking_native_crashes_the_interpreter() {
    for call in CLAMP_PANICS {
        let program = clamp_program(call);
        let runner = |a: Arm| status_and_stderr("--interpret", &program, a);
        let program_panic = |o: &(Option<i32>, String)| o.0 == Some(101) && clamp_messages(&o.1).len() == 1 && !o.1.contains("crashed");
        let crash = |_: &(Option<i32>, String), m: &(Option<i32>, String)| m.1.contains("interpreter thread crashed");
        mutant::killed(call, "nativecatch", &runner, ("the program's panic", &program_panic), &crash).unwrap_or_else(|e| panic!("{e}"));
    }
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
