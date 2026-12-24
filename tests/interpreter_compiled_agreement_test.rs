//! Programs the compiled build rejects or fails must not pass interpreted (the compiled program is the oracle,
//! ADR-0038 ladder 2). Each case is a reduced repro from ecosystem work; the expected behavior is the compiled one.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn run(name: &str, src: &str) -> (i32, String, String) {
    let scratch = Scratch::new(&format!("agree-{name}"));
    let dir = scratch.path().to_path_buf();
    let p = dir.join("main.wj");
    std::fs::write(&p, src).unwrap();
    let o = Command::new(WJ).args(["run", "--interpret", "--no-lint"]).arg(&p).stdin(std::process::Stdio::null()).output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into())
}

/// `text.chars().len()`: Rust's `Chars` has no `len` (E0599 in the compiled build), so the interpreted run fails
/// too, naming `.count()`; the same through a size-keeping adapter. ADR-0039 decision H: `.len()` on an iterator is WJ0035
/// ("an iterator is used as a list") with `.count()` as its fix, from the checker or, for a program that skipped it, the
/// interpreter's guard with the same wording.
#[test]
fn len_of_chars_is_refused_like_the_compiled_build() {
    for (name, expr) in [("chars", "\"héllo\".chars().len()"), ("char_indices", "\"héllo\".char_indices().len()"), ("mapped", "\"abc\".chars().map(|c| c).len()")] {
        let (code, out, err) = run(name, &format!("fn main() {{\n    let n = {expr}\n    println(\"${{n}}\")\n}}\n"));
        assert_ne!(code, 0, "{name}: interpreted run passed: {out}");
        assert!(err.contains("an iterator is used as a list") && err.contains("`len`") && err.contains(".count()"), "{name}: {err}");
    }
}

/// What the compiled build accepts still runs: `count()` on `Chars`, `len()` on exact-size iterators.
#[test]
fn exact_size_iterators_keep_len_and_chars_keeps_count() {
    let (code, out, err) = run(
        "ok",
        "fn main() {\n    let v = vec![1, 2, 3]\n    let a = \"héllo\".chars().count()\n    let b = v.iter().len()\n    let c = v.iter().map(|x| x + 1).len()\n    let d = \"héllo\".bytes().len()\n    println(\"${a} ${b} ${c} ${d}\")\n}\n",
    );
    assert_eq!((code, out.as_str()), (0, "5 3 3 6\n"), "{err}");
}

/// An `@test` function that returns `Err` fails, as the compiled harness fails it (a Rust test returning
/// `Result::Err` prints `Error: ..` and fails); one returning `Ok` passes. Found by the ecosystem audit: the
/// interpreted runner dropped the returned value and reported the failing test as ok.
#[test]
fn a_test_returning_err_fails_interpreted_like_the_compiled_harness() {
    let dir = Scratch::new("agree-test-err");
    std::fs::write(
        dir.join("result_test.wj"),
        "fn parse(s: string) -> Result<int, string> {\n    if s == \"1\" {\n        Ok(1)\n    } else {\n        Err(\"not one: ${s}\")\n    }\n}\n\n@test\nfn test_ok() -> Result<(), string> {\n    let n = parse(\"1\")?\n    assert_eq(n, 1)\n    Ok(())\n}\n\n@test\nfn test_err() -> Result<(), string> {\n    let n = parse(\"2\")?\n    assert_eq(n, 2)\n    Ok(())\n}\n",
    )
    .unwrap();
    let o = Command::new(WJ).args(["test", "--interpret"]).current_dir(&dir).stdin(std::process::Stdio::null()).output().unwrap();
    let (out, err) = (String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert_ne!(o.status.code(), Some(0), "{out}{err}");
    assert!(out.contains("test_ok ... ok"), "{out}{err}");
    assert!(out.contains("test_err ... FAILED"), "{out}{err}");
    assert!(format!("{out}{err}").contains("not one: 2"), "the Err value is reported: {out}{err}");
}

fn project(name: &str, files: &[(&str, &str)]) -> Scratch {
    let dir = Scratch::new(&format!("agree-{name}"));
    for (path, text) in files {
        let p = dir.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    dir
}

fn wj_in(dir: &std::path::Path, args: &[&str]) -> (i32, String, String) {
    let o = Command::new(WJ).args(args).current_dir(dir).env("WJ_NO_STALE_WARN", "1").stdin(std::process::Stdio::null()).output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into(), String::from_utf8_lossy(&o.stderr).into())
}

/// A runner in `tools/` and a test in `tests/` import a module from the project root (the manifest's directory), as
/// `wj check` accepts and the reference documents; no folder name is assumed (game logic audit, S1-subdir-import).
#[test]
fn a_file_in_a_subdirectory_imports_a_module_from_the_project_root() {
    let dir = project(
        "subdir-import",
        &[
            ("wj.toml", "[package]\nname = \"subdir_import\"\nversion = \"0.1.0\"\n"),
            ("lib_a.wj", "pub fn double(x: int) -> int {\n    x * 2\n}\n"),
            ("tools/runner.wj", "use lib_a::double\n\nfn main() {\n    println(\"${double(21)}\")\n}\n"),
            ("checks/deep/runner2.wj", "use lib_a::double\n\nfn main() {\n    println(\"${double(4)}\")\n}\n"),
            ("tests/a_test.wj", "use lib_a::double\n\n@test\nfn doubles() {\n    assert_eq(double(2), 4)\n}\n"),
        ],
    );
    let (code, out, err) = wj_in(&dir, &["run", "--interpret", "tools/runner.wj"]);
    assert_eq!((code, out.as_str()), (0, "42\n"), "{err}");
    let (code, out, err) = wj_in(&dir, &["run", "--interpret", "checks/deep/runner2.wj"]);
    assert_eq!((code, out.as_str()), (0, "8\n"), "{err}");
    let (code, out, err) = wj_in(&dir, &["test", "--interpret"]);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("doubles ... ok"), "{out}{err}");
}

/// Two modules each declare `Item`; each decodes JSON into its own (S1 from the game project: the decoder looked the
/// struct up by its bare name and found neither). The drift case `repros/same_named_struct_decode/` holds the compiled
/// result.
#[test]
fn json_decodes_into_the_struct_the_decoding_module_declares() {
    let read = |f: &str| std::fs::read_to_string(format!("{}/tests/drift_corpus/repros/same_named_struct_decode/{f}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let (main, shop, stock) = (read("main.wj"), read("shop.wj"), read("stock.wj"));
    let dir = project("same-named-decode", &[("main.wj", &main), ("shop.wj", &shop), ("stock.wj", &stock)]);
    let (code, out, err) = wj_in(&dir, &["run", "--interpret", "--no-lint", "main.wj"]);
    assert_eq!((code, out.as_str()), (0, "shop ok 1 a 3\nstock ok 2 c 1\n"), "{err}");
}

/// `f64::from_bits` / `f32::from_bits` decode IEEE bits, as the compiled build does (the interpreter
/// reported "`u64` has no method `from_bits`"); `to_bits` round-trips.
#[test]
fn float_from_bits_round_trips_like_the_compiled_build() {
    let (code, out, err) = run(
        "from-bits",
        "fn main() {\n    let b: u64 = 4612811918334230528\n    let f = f64::from_bits(b)\n    let g = f32::from_bits(1069547520)\n    println(\"${f} ${f.to_bits() == b} ${g}\")\n}\n",
    );
    assert_eq!((code, out.as_str()), (0, "2.5 true 1.5\n"), "{err}");
}

/// A decode into `other::State` when no module `other` is in reach fails; it never falls back to the `State` the decoding
/// module declares itself (the game host ran `skills.wj` without `state_model.wj`: every `world` input decoded into the
/// skills module's own `State` and was rejected).
#[test]
fn a_decode_into_a_type_of_a_missing_module_never_uses_a_same_named_local_type() {
    let (code, out, err) = run(
        "missing-module-decode",
        "use std::json\n\nstruct State {\n    level: int,\n}\n\nfn main() {\n    let r: Result<other::State, string> = json.parse_string(\"{\\\"level\\\":1}\")\n    match r {\n        Ok(_) => println(\"decoded\"),\n        Err(e) => println(\"err ${e}\"),\n    }\n}\n",
    );
    assert!(code != 0 || (out.starts_with("err ") && out.contains("other")), "decoded into the local State: {out}{err}");
}

/// A field's type is a name of the module that declares the struct. The module that decodes imports `parse_string` and
/// never `json`; it declares an `Inner`, a `Kind` and a `Value` of its own, and none of them is what `Doc`'s fields are.
/// The decoder used to look field types up in the decoding module: `json::Value` failed with "no module `json` is in
/// scope", and `Inner` and `Kind` were the caller's.
#[test]
fn json_decodes_a_field_as_the_type_its_declaring_module_names() {
    let models = "use std::json\nuse std::json::Value\n\npub struct Inner { pub x: int }\n\npub enum Kind { Raw(json::Value), Of(Inner) }\n\npub struct Doc {\n    pub inner: Inner,\n    pub extra: json::Value,\n    pub bare: Value,\n    pub many: Vec<json::Value>,\n    pub maybe: Option<json::Value>,\n    pub raw: Kind,\n    pub of: Kind,\n}\n\npub fn text(d: Doc) -> string {\n    json.to_string(d) ?? \"not encodable\"\n}\n";
    let main = "mod models\nuse models::Doc\nuse std::json::parse_string\n\nstruct Inner { y: string }\n\nstruct Value { z: int }\n\nenum Kind { Off }\n\nfn main() {\n    let r: Result<Doc, string> = parse_string(\"{\\\"inner\\\":{\\\"x\\\":4},\\\"extra\\\":{\\\"a\\\":[1,2]},\\\"bare\\\":null,\\\"many\\\":[1,\\\"s\\\"],\\\"maybe\\\":true,\\\"raw\\\":{\\\"Raw\\\":7},\\\"of\\\":{\\\"Of\\\":{\\\"x\\\":5}}}\")\n    match r {\n        Ok(d) => println(models::text(d)),\n        Err(e) => println(\"err ${e}\"),\n    }\n    let own: Result<Value, string> = parse_string(\"{\\\"z\\\":2}\")\n    match own {\n        Ok(v) => println(\"own ${v.z}\"),\n        Err(e) => println(\"err ${e}\"),\n    }\n}\n";
    let dir = project(
        "field-type-scope",
        &[("main.wj", main), ("models.wj", models)],
    );
    let (code, out, err) = wj_in(&dir, &["run", "--interpret", "--no-lint", "main.wj"]);
    let _ = std::fs::remove_dir_all(&dir);
    let want = "{\"inner\":{\"x\":4},\"extra\":{\"a\":[1,2]},\"bare\":null,\"many\":[1,\"s\"],\"maybe\":true,\"raw\":{\"Raw\":7},\"of\":{\"Of\":{\"x\":5}}}\nown 2\n";
    assert_eq!((code, out.as_str()), (0, want), "{err}");
}

/// The same for an enum decoded directly from another module: its payloads are names of the module that declares it.
#[test]
fn json_decodes_an_enum_payload_as_the_type_its_declaring_module_names() {
    let models = r#"use std::json

pub struct Inner { pub x: int }

pub enum Kind { Raw(json::Value), Of(Inner), Named { v: Inner } }

pub fn text(k: Kind) -> string {
    json.to_string(k) ?? "not encodable"
}
"#;
    let main = r#"mod models
use std::json::parse_string

struct Inner { y: string }

enum Kind { Off }

fn main() {
    for t in ["{\"Raw\":[1]}", "{\"Of\":{\"x\":5}}", "{\"Named\":{\"v\":{\"x\":6}}}"] {
        let r: Result<models::Kind, string> = parse_string(t)
        match r {
            Ok(k) => println(models::text(k)),
            Err(e) => println("err ${e}"),
        }
    }
}
"#;
    let dir = project(
        "enum-payload-scope",
        &[("main.wj", main), ("models.wj", models)],
    );
    let (code, out, err) = wj_in(&dir, &["run", "--interpret", "--no-lint", "main.wj"]);
    let _ = std::fs::remove_dir_all(&dir);
    let want = "{\"Raw\":[1]}\n{\"Of\":{\"x\":5}}\n{\"Named\":{\"v\":{\"x\":6}}}\n";
    assert_eq!((code, out.as_str()), (0, want), "{err}");
}

/// Every way a `use` brings `json::Value` in names the same type.
#[test]
fn json_value_is_found_through_each_spelling_of_its_import() {
    let body = |ty: &str| {
        format!("struct Doc {{ f: {ty} }}\n\nfn main() {{\n    let r: Result<Doc, string> = parse_string(\"{{\\\"f\\\":{{\\\"z\\\":1}}}}\")\n    match r {{\n        Ok(d) => println(to_string(d) ?? \"not encodable\"),\n        Err(e) => println(\"err ${{e}}\"),\n    }}\n}}\n")
    };
    let fns = "use std::json::parse_string\nuse std::json::to_string\n";
    for (name, src) in [
        (
            "module",
            format!("{fns}use std::json\n{}", body("json::Value")),
        ),
        (
            "renamed",
            format!("{fns}use std::json as j\n{}", body("j::Value")),
        ),
        (
            "item",
            format!("{fns}use std::json::Value\n{}", body("Value")),
        ),
        ("full-path", format!("{fns}{}", body("std::json::Value"))),
        ("glob", format!("use std::json::*\n{}", body("Value"))),
    ] {
        let (code, out, err) = run(&format!("json-value-{name}"), &src);
        assert_eq!(
            (code, out.as_str()),
            (0, "{\"f\":{\"z\":1}}\n"),
            "{name}: {err}"
        );
    }
    // the declaring module must still import it: the compiled build refuses this struct (WJ0006)
    let (_, out, _) = run(
        "json-value-unimported",
        &format!("{fns}{}", body("json::Value")),
    );
    assert!(out.contains("no module `json` is in scope"), "{out}");
    // a std type JSON cannot make is named as written
    let (_, out, _) = run(
        "json-regex",
        &format!("{fns}use std::regex::Regex\n{}", body("Regex")),
    );
    assert!(out.contains("cannot decode JSON into `Regex`"), "{out}");
}

/// The program both glob tests run: `f` is the module's own or imported `Value { z: int }`, `g` is `json::Value`. Reading
/// `d.f.z` works only on the struct, and only the struct refuses the unknown field `w`.
const VALUE_AND_JSON_VALUE: &str = r#"
struct Doc { f: Value, g: json::Value }

fn main() {
    let r: Result<Doc, string> = json.parse_string("{\"f\":{\"z\":1},\"g\":{\"w\":2}}")
    match r {
        Ok(d) => println("${d.f.z} ${json.stringify(d.g) ?? ""}"),
        Err(e) => println("err ${e}"),
    }
    let extra: Result<Doc, string> = json.parse_string("{\"f\":{\"z\":1,\"w\":2},\"g\":0}")
    match extra {
        Ok(_) => println("accepted"),
        Err(e) => println("err ${e}"),
    }
}
"#;
const VALUE_AND_JSON_VALUE_OUT: &str =
    "1 {\"w\":2}\nerr $.f.w: unknown field `w`, expected `z` at line 1 column 15\n";

/// `use std::json::*` brings in a `Value`, and the module declares one: the module's own is what `Value` means.
#[test]
fn json_decodes_into_the_modules_own_type_over_a_std_glob() {
    let src = format!(
        "use std::json\nuse std::json::*\n\nstruct Value {{ z: int }}\n{VALUE_AND_JSON_VALUE}"
    );
    let (code, out, err) = run("own-type-over-glob", &src);
    assert_eq!((code, out.as_str()), (0, VALUE_AND_JSON_VALUE_OUT), "{err}");
}

/// The same when the module imports its `Value` by name from another module: a named import wins over a glob.
#[test]
fn json_decodes_into_a_type_imported_by_name_over_a_std_glob() {
    let main = format!(
        "mod models\nuse models::Value\nuse std::json\nuse std::json::*\n{VALUE_AND_JSON_VALUE}"
    );
    let files = [
        ("main.wj", main.as_str()),
        ("models.wj", "pub struct Value { pub z: int }\n"),
    ];
    let dir = project("imported-type-over-glob", &files);
    let (code, out, err) = wj_in(&dir, &["run", "--interpret", "--no-lint", "main.wj"]);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!((code, out.as_str()), (0, VALUE_AND_JSON_VALUE_OUT), "{err}");
}

/// A `use` in a function body adds to the names of its module and takes none away: `Value` still comes from the module's
/// glob, or from the module's own declaration when it has one.
#[test]
fn json_target_types_keep_their_meaning_after_a_use_in_a_function_body() {
    let main = r#"
fn main() {
    use std::math
    let r: Result<Value, string> = json.parse_string("{\"z\":1,\"w\":2}")
    match r {
        Ok(_) => println("any json"),
        Err(e) => println("err ${e}"),
    }
}
"#;
    let head = "use std::json\nuse std::json::*\n";
    let (code, out, err) = run("body-use-module-glob", &format!("{head}{main}"));
    assert_eq!((code, out.as_str()), (0, "any json\n"), "{err}");
    let (code, out, err) = run(
        "body-use-own-type",
        &format!("{head}struct Value {{ z: int }}\n{main}"),
    );
    assert_eq!(
        (code, out.as_str()),
        (
            0,
            "err $.w: unknown field `w`, expected `z` at line 1 column 10\n"
        ),
        "{err}"
    );
}

/// `use std::json::*` in a function body is the innermost scope: `Value` is `json::Value` there, even in a module that
/// declares a `Value` of its own.
#[test]
fn json_target_types_come_from_a_std_glob_in_the_function_body() {
    for (name, decl) in [
        ("alone", ""),
        ("over-own-type", "struct Value { z: int }\n"),
    ] {
        let src = format!("use std::json\n{decl}\nfn main() {{\n    use std::json::*\n    let r: Result<Value, string> = json.parse_string(\"{{\\\"z\\\":1,\\\"w\\\":2}}\")\n    match r {{\n        Ok(v) => println(json.stringify(v) ?? \"\"),\n        Err(e) => println(\"err ${{e}}\"),\n    }}\n}}\n");
        let (code, out, err) = run(&format!("body-glob-{name}"), &src);
        assert_eq!(
            (code, out.as_str()),
            (0, "{\"w\":2,\"z\":1}\n"),
            "{name}: {err}"
        );
    }
}

/// A project whose `main` prints and whose module `util` declares `a` and `c` but not `b`; `main.wj` imports `b`
/// by name in a brace group, in a function that nothing calls.
fn missing_import_project(name: &str) -> Scratch {
    project(
        name,
        &[
            ("wj.toml", "[package]\nname = \"missing_import\"\nversion = \"0.1.0\"\n"),
            ("src/util.wj", "pub fn a() -> int {\n    1\n}\n\npub fn c() -> int {\n    3\n}\n"),
            ("src/main.wj", "use util::{a, b}\n\nfn never_called() -> int {\n    b()\n}\n\nfn main() {\n    println(\"MAIN RAN ${a()}\")\n}\n"),
            ("src/util_test.wj", "use util::a\n\n@test\nfn test_a_alone_is_fine() {\n    assert_eq(a(), 1)\n}\n"),
        ],
    )
}

/// Every name of an explicit import is resolved when the program loads, not when a function using it runs
/// (task t-53a8b5). `b` is missing from `util` and only a function nothing calls names it: the compiled check
/// (`wj check`, the code and text `wj build` stops with) and the interpreter's load (`wj test --interpret`, whose
/// passing test never touches `b`) report the same code and text, and nothing of `main` runs.
///
/// Must-fail mutant (verified by hand, not committed): in `Interpreter::bind_uses` (src/interpreter/project.rs)
/// change `} else if defs.is_empty() {` to `} else if false {`. The missing name is then left unbound until a call,
/// the passing test no longer fails at load, and the `FAILED` assertion below fails.
#[test]
fn a_missing_name_in_a_brace_import_of_an_uncalled_function_fails_at_load_in_both_modes() {
    let dir = missing_import_project("eager-missing");
    let (code, out, err) = wj_in(dir.path(), &["check"]);
    let compiled = format!("{out}{err}");
    assert_ne!(code, 0, "{compiled}");
    assert!(
        compiled.contains("error[WJ0006]: unresolved import `util::b`"),
        "{compiled}"
    );

    let (code, out, err) = wj_in(dir.path(), &["test", "--interpret"]);
    let interpreted = format!("{out}{err}");
    assert_ne!(code, 0, "{interpreted}");
    assert!(
        interpreted.contains("test_a_alone_is_fine ... FAILED"),
        "the load must fail the test that never uses `b`: {interpreted}"
    );
    // the same code and the same text as the compiled check (shared from `resolve::unresolved_import_message`)
    assert!(
        interpreted.contains("unresolved import `util::b` (WJ0006)"),
        "{interpreted}"
    );
    assert!(!interpreted.contains("E0432"), "{interpreted}");
    assert!(
        !interpreted.contains("MAIN RAN"),
        "nothing of main runs: {interpreted}"
    );

    // `wj run --interpret` refuses the same program before it loads: same code and text, no output from main
    let (code, out, err) = wj_in(dir.path(), &["run", "--interpret", "src/main.wj"]);
    assert_ne!(code, 0, "{out}{err}");
    assert!(out.is_empty(), "nothing printed from main: {out}");
    assert!(
        err.contains("error[WJ0006]: unresolved import `util::b`"),
        "{err}"
    );
}

/// What the eager check must keep: glob imports, aliased imports, a brace group of declared names, a module
/// imported by name, an enum with its variants and a constant all resolve and run.
#[test]
fn glob_aliased_and_brace_imports_of_declared_names_still_run() {
    let dir = project(
        "eager-ok",
        &[
            ("wj.toml", "[package]\nname = \"eager_ok\"\nversion = \"0.1.0\"\n"),
            (
                "src/util.wj",
                "pub const LIMIT: int = 7\n\npub enum Kind {\n    Small,\n    Big,\n}\n\npub fn a() -> int {\n    1\n}\n\npub fn c() -> int {\n    3\n}\n",
            ),
            ("src/inner.wj", "pub fn deep() -> int {\n    40\n}\n"),
            (
                "src/main.wj",
                "use util::*\nuse util::a as one\nuse util::c as three\nuse util::{LIMIT, Kind}\nuse inner\n\nfn main() {\n    let k = Kind::Big\n    let n = match k {\n        Kind::Small => 0,\n        Kind::Big => 1,\n    }\n    println(\"${a()} ${one()} ${three()} ${c()} ${LIMIT} ${n} ${inner::deep()}\")\n}\n",
            ),
        ],
    );
    let (code, out, err) = wj_in(dir.path(), &["run", "--interpret", "src/main.wj"]);
    assert_eq!((code, out.as_str()), (0, "1 1 3 3 7 1 40\n"), "{err}");
}
