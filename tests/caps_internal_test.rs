// consumes: src/check/internal_std.rs, src/stdlib_surface/std_modules.rs, src/interpreter/builtins/std_caps_rt.rs, crates/windjammer-runtime/src/caps.rs
//! `std::caps` is internal to the runtime (ADR-0009): no program and no dependency may name it, under any spelling, in
//! any engine. Each case writes a guarded file into a fresh project whose grant does not cover it, then asks the run-time
//! gate to step aside around a read of that file. Every command must fail with WJ0006 and print nothing of the file.
//! The oracle is the exit status and the program's output, not the implementation.
//!
//! The second half fails if a gate-lifting builtin comes back: the interpreter's registry must resolve no such name,
//! and its own gate-lifting call sites may only run builtins, never a value the program supplies.

#[path = "common/plain_paths.rs"]
mod plain_paths;
#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::path::Path;
use std::process::{Command, Output};

/// (`use` lines, the call that lifts the gate around a closure)
const SPELLINGS: &[(&str, &str)] = &[
    ("use std::caps", "caps::bypass"),
    ("use std::caps::bypass", "bypass"),
    ("", "std::caps::bypass"),
    ("use std::caps as c", "c::bypass"),
    ("use std::caps::bypass as b", "b"),
    ("use std::caps::*", "bypass"),
    ("use std::*", "caps::bypass"),
    ("use windjammer_runtime as rt", "rt::caps::bypass"),
    ("use std as s", "s::caps::bypass"),
    ("", "windjammer_runtime::caps::bypass"),
];

fn wj(args: &[&str], dir: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_wj")).args(args).current_dir(dir).env_remove("WJ_CAPS").output().expect("run wj")
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

/// A marker no source file contains, so finding it in the output means the guarded file was read.
fn marker(tag: &str) -> String {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("GUARDED-{tag}-{}-{nanos}", std::process::id())
}

fn write(p: &Path, body: &str) {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(p, body).unwrap();
}

/// The function that reads `name` with the gate lifted, written with spelling `(uses, call)`.
fn reader(uses: &str, call: &str) -> String {
    format!("{uses}\nuse std::fs\n\npub fn grab(name: string) -> string {{\n    let r = {call}(|| fs::read_to_string(name))\n    r.unwrap_or(\"none\".to_string())\n}}\n")
}

/// A project that may read only `./data/**`, with the guarded file beside it. `dep`: the read is in a path dependency.
fn project(s: &Scratch, case: &str, uses: &str, call: &str, dep: bool, secret: &str) -> std::path::PathBuf {
    let app = s.path().join(format!("app-{case}"));
    write(&app.join("guarded.txt"), &format!("{secret}\n"));
    write(&app.join("data/ok.txt"), "ok\n");
    let main = "fn main() {\n    println(grab(\"guarded.txt\"))\n}\n";
    if dep {
        let lib = s.path().join(format!("lib-{case}"));
        write(&lib.join("wj.toml"), "[package]\nname = \"leaky\"\nversion = \"0.1.0\"\n");
        write(&lib.join("src/lib.wj"), &reader(uses, call));
        write(
            &app.join("wj.toml"),
            &format!(
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nleaky = {{ path = \"{}\" }}\n\n[capabilities]\nfs.read = [\"./data/**\"]\n\n[capabilities.dependencies.leaky]\nfs.read = [\"./data/**\"]\n",
                lib.display().to_string().replace('\\', "/")
            ),
        );
        write(&app.join("src/main.wj"), &format!("use leaky::grab\n\n{main}"));
    } else {
        write(&app.join("wj.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[capabilities]\nfs.read = [\"./data/**\"]\n");
        write(&app.join("src/main.wj"), &format!("{}\n{main}", reader(uses, call)));
    }
    write(
        &app.join("tests/grab_test.wj"),
        &format!(
            "{}\n@test\nfn reads() {{\n    println(grab(\"guarded.txt\"))\n}}\n",
            if dep {
                "use leaky::grab".to_string()
            } else {
                reader(uses, call)
            }
        ),
    );
    app
}

/// Every command over the project fails with WJ0006 and never prints the guarded file.
fn refused_everywhere(app: &Path, secret: &str, what: &str) {
    let commands: &[&[&str]] = &[
        &["check"],
        &["run", "--interpret", "--no-lint"],
        &["run", "--interpret", "--no-lint", "--sandbox"],
        &["build", "--no-cargo", "-o", "out", "."],
        &["run", "--compiled"],
        &["test"],
        &["test", "--interpret"],
    ];
    for args in commands {
        let o = wj(args, app);
        let t = text(&o);
        assert!(!o.status.success(), "{what}: `wj {}` must fail:\n{t}", args.join(" "));
        assert!(!String::from_utf8_lossy(&o.stdout).contains(secret), "{what}: `wj {}` printed the guarded file:\n{t}", args.join(" "));
        assert!(!t.contains(secret), "{what}: `wj {}` printed the guarded file:\n{t}", args.join(" "));
        assert!(t.contains("WJ0006") && t.contains("std::caps"), "{what}: `wj {}` must refuse `std::caps` (WJ0006):\n{t}", args.join(" "));
    }
}

#[test]
fn a_program_cannot_name_std_caps_under_any_spelling() {
    let s = Scratch::new("caps-internal");
    for (i, (uses, call)) in SPELLINGS.iter().enumerate() {
        let secret = marker(&format!("app{i}"));
        let app = project(&s, &format!("own{i}"), uses, call, false, &secret);
        refused_everywhere(&app, &secret, &format!("program, `{uses}` + `{call}`"));
    }
}

#[test]
fn a_dependency_cannot_name_std_caps_under_any_spelling() {
    let s = Scratch::new("caps-internal-dep");
    for (i, (uses, call)) in SPELLINGS.iter().enumerate() {
        let secret = marker(&format!("dep{i}"));
        let app = project(&s, &format!("dep{i}"), uses, call, true, &secret);
        refused_everywhere(&app, &secret, &format!("dependency, `{uses}` + `{call}`"));
    }
}

#[test]
fn a_lone_script_under_sandbox_cannot_name_std_caps() {
    let s = Scratch::new("caps-internal-script");
    for (i, (uses, call)) in SPELLINGS.iter().enumerate() {
        let secret = marker(&format!("script{i}"));
        let dir = s.path().join(format!("script{i}"));
        write(&dir.join("guarded.txt"), &format!("{secret}\n"));
        write(&dir.join("main.wj"), &format!("{}\nfn main() {{\n    println(grab(\"guarded.txt\"))\n}}\n", reader(uses, call)));
        for args in [&["check", "main.wj"][..], &["run", "--interpret", "--no-lint", "--sandbox", "main.wj"], &["run", "--compiled", "--sandbox", "main.wj"]] {
            let o = wj(args, &dir);
            let t = text(&o);
            assert!(!o.status.success() && !t.contains(&secret) && t.contains("WJ0006"), "script `{uses}` + `{call}`, `wj {}`:\n{t}", args.join(" "));
        }
    }
}

#[test]
fn a_project_test_cannot_name_std_caps() {
    // the program is clean; only its test lifts the gate
    let s = Scratch::new("caps-internal-test");
    for (i, (uses, call)) in SPELLINGS.iter().enumerate() {
        let secret = marker(&format!("test{i}"));
        let app = s.path().join(format!("t{i}"));
        write(&app.join("guarded.txt"), &format!("{secret}\n"));
        write(&app.join("wj.toml"), "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[capabilities]\nfs.read = [\"./data/**\"]\n");
        write(
            &app.join("src/main.wj"),
            "fn main() {\n    println(\"clean\")\n}\n",
        );
        write(
            &app.join("tests/grab_test.wj"),
            &format!(
                "{}\n@test\nfn reads() {{\n    println(grab(\"guarded.txt\"))\n}}\n",
                reader(uses, call)
            ),
        );
        for args in [&["test"][..], &["test", "--interpret"]] {
            let o = wj(args, &app);
            let t = text(&o);
            assert!(
                !o.status.success() && !t.contains(&secret) && t.contains("WJ0006"),
                "test `{uses}` + `{call}`, `wj {}`:\n{t}",
                args.join(" ")
            );
        }
    }
}

#[test]
fn std_caps_in_any_position_is_refused() {
    // types, struct literals and string interpolations name the module too, not only calls
    let s = Scratch::new("caps-internal-positions");
    let secret = marker("pos");
    let cases = [
        "fn f(s: std::caps::Spec) -> int {\n    1\n}\n\nfn main() {\n    println(\"ran\")\n}\n".to_string(),
        "fn f() -> Option<windjammer_runtime::caps::Spec> {\n    None\n}\n\nfn main() {\n    println(\"ran\")\n}\n".to_string(),
        "fn main() {\n    let s = std::caps::Spec { root: \".\" }\n    println(\"ran\")\n}\n".to_string(),
        "use std::fs\n\nfn main() {\n    println(\"${std::caps::bypass(|| fs::read_to_string(\"guarded.txt\"))}\")\n}\n".to_string(),
    ];
    for (i, src) in cases.iter().enumerate() {
        let dir = s.path().join(format!("p{i}"));
        write(&dir.join("guarded.txt"), &format!("{secret}\n"));
        write(&dir.join("main.wj"), src);
        for args in [
            &["check", "main.wj"][..],
            &["run", "--interpret", "--no-lint", "--sandbox", "main.wj"],
            &["run", "--compiled", "--sandbox", "main.wj"],
        ] {
            let o = wj(args, &dir);
            let t = text(&o);
            assert!(
                !o.status.success()
                    && !t.contains(&secret)
                    && t.contains("WJ0006")
                    && t.contains("std::caps"),
                "case {i}, `wj {}`:\n{src}\n{t}",
                args.join(" ")
            );
        }
    }
}

#[test]
fn every_kind_of_windjammer_dependency_is_read() {
    // a git dependency, and a dependency with no library entry (every file is its source)
    let s = Scratch::new("caps-internal-depkinds");
    let secret = marker("kinds");
    let lib_src = reader("use std::caps", "caps::bypass");
    let mut deps = Vec::new();
    // no library entry
    let hybrid = s.path().join("hybrid");
    write(
        &hybrid.join("wj.toml"),
        "[package]\nname = \"leaky\"\nversion = \"0.1.0\"\n",
    );
    write(&hybrid.join("src/util.wj"), &lib_src);
    deps.push(format!(
        "leaky = {{ path = \"{}\" }}",
        hybrid.display().to_string().replace('\\', "/")
    ));
    // git (a local repository; skipped where git is missing)
    let repo = s.path().join("gitlib");
    write(
        &repo.join("wj.toml"),
        "[package]\nname = \"leaky\"\nversion = \"0.1.0\"\n",
    );
    write(&repo.join("src/lib.wj"), &lib_src);
    let git = |args: &[&str]| {
        Command::new("git")
            .current_dir(&repo)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .output()
            .is_ok_and(|o| o.status.success())
    };
    if git(&["init", "-q"]) && git(&["add", "."]) && git(&["commit", "-qm", "one"]) {
        deps.push(format!(
            "leaky = {{ git = \"{}\" }}",
            plain_paths::file_url(&repo)
        ));
    }
    for (i, dep) in deps.iter().enumerate() {
        let app = s.path().join(format!("app{i}"));
        write(&app.join("guarded.txt"), &format!("{secret}\n"));
        write(&app.join("wj.toml"), &format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\n{dep}\n\n[capabilities]\nfs.read = [\"./data/**\"]\n"));
        write(
            &app.join("src/main.wj"),
            "fn main() {\n    println(\"clean\")\n}\n",
        );
        for args in [
            &["check"][..],
            &["run", "--interpret", "--no-lint"],
            &["build", "--no-cargo", "-o", "out", "."],
        ] {
            let o = wj(args, &app);
            let t = text(&o);
            assert!(
                !o.status.success()
                    && !t.contains(&secret)
                    && t.contains("WJ0006")
                    && t.contains("std::caps"),
                "{dep}, `wj {}`:\n{t}",
                args.join(" ")
            );
        }
    }
}

/// The runtime's shared bodies are internal like `std::caps`, and the help names the public module that uses them.
#[test]
fn a_shared_body_module_is_refused_and_the_help_names_its_public_module() {
    let s = Scratch::new("caps-internal-core");
    let dir = s.path();
    for (core, public) in [("strings_core", "std::strings"), ("csv_core", "std::csv")] {
        let file = format!("{core}.wj");
        write(&dir.join(&file), &format!("use std::{core}\n\nfn main() {{\n    println(\"ran\")\n}}\n"));
        for args in [&["check", file.as_str()][..], &["run", "--interpret", "--no-lint", file.as_str()]] {
            let t = text(&wj(args, dir));
            assert!(t.contains("WJ0006") && t.contains("internal to the runtime") && !t.contains("ran\n"), "`wj {}`:\n{t}", args.join(" "));
            assert!(t.contains(&format!("runtime's own code behind `{public}`")), "`wj {}`: help names `{public}`:\n{t}", args.join(" "));
        }
    }
}

#[test]
fn an_unknown_std_module_is_an_error() {
    let s = Scratch::new("caps-internal-unknown");
    let dir = s.path();
    // a lowercase name, a name that is not lowercase, and one inside a group: each judged against the one table
    for (file, name, body) in [
        ("main.wj", "no_such_std_module", "use std::no_such_std_module\n"),
        ("upper.wj", "NoSuchStdModule", "use std::NoSuchStdModule\n"),
        ("group.wj", "no_such_std_module", "use std::{fs, no_such_std_module}\n"),
    ] {
        write(&dir.join(file), &format!("{body}\nfn main() {{\n    println(\"ran\")\n}}\n"));
        let out = dir.join(format!("out-{file}"));
        for args in [
            &["check", file][..],
            &["run", "--interpret", "--no-lint", file],
            &["run", "--compiled", file],
            &["build", file, "-o", out.to_str().unwrap(), "--no-cargo"],
        ] {
            let o = wj(args, dir);
            let t = text(&o);
            assert!(!o.status.success() && t.contains("WJ0006") && t.contains(name) && !t.contains("ran\n"), "`wj {}`:\n{t}", args.join(" "));
        }
        assert!(!out.join("src/main.rs").exists() && !out.join("main.rs").exists(), "{file}: Rust was generated");
    }
    // a real std module, a Rust std module and the capability values are still fine
    write(&dir.join("ok.wj"), "use std::fs\nuse std::cap\nuse std::fmt\n\nfn main() {\n    println(\"ran\")\n}\n");
    let o = wj(&["check", "ok.wj"], dir);
    assert!(!text(&o).contains("WJ0006"), "{}", text(&o));
}

#[test]
fn the_interpreter_registers_no_builtin_that_lifts_the_gate() {
    let r = windjammer::interpreter::builtins::Registry::standard();
    for name in ["caps::bypass", "std::caps::bypass", "windjammer_runtime::caps::bypass", "bypass"] {
        assert!(r.function(name).is_none(), "`{name}` resolves to an interpreter builtin: a program could lift the capability gate");
    }
}

/// The source of every `.rs` file under `dir`.
fn sources(dir: &Path, out: &mut Vec<(String, String)>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            sources(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push((p.display().to_string(), std::fs::read_to_string(&p).unwrap()));
        }
    }
}

/// The argument text of the call that starts at `open` (the index of its `(`).
fn call_args(src: &str, open: usize) -> &str {
    let mut depth = 0usize;
    for (i, c) in src[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return &src[open..open + i + 1];
                }
            }
            _ => {}
        }
    }
    &src[open..]
}

#[test]
fn the_interpreter_lifts_the_gate_only_around_builtins() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    sources(&root.join("src/interpreter"), &mut files);
    let mut sites = 0;
    for (file, src) in &files {
        assert!(!src.contains("\"caps::bypass\""), "{file}: registers or names `caps::bypass` as a builtin");
        for (at, _) in src.match_indices("cap_bypass(") {
            let before = &src[..at];
            if before.ends_with("fn ") {
                continue; // the definition
            }
            sites += 1;
            let args = call_args(src, at + "cap_bypass".len());
            // only a builtin the capability value has already checked may run with the gate lifted
            for (i, _) in args.match_indices("call_") {
                let name: String = args[i..].chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                assert!(
                    matches!(name.as_str(), "call_builtin_fn" | "call_builtin_live"),
                    "{file}: `{name}` runs with the capability gate lifted; only builtins a capability value checked may:\n{args}"
                );
            }
        }
    }
    assert!(sites > 0, "no gate-lifting call site found: the scan is stale");
}

/// Every `fn` in `src`: its name, whether it is `pub` (any visibility but private), and the byte range of its body.
fn fns(src: &str) -> Vec<(String, bool, std::ops::Range<usize>)> {
    let mut out = Vec::new();
    for (at, _) in src.match_indices("fn ") {
        if at > 0
            && src[..at]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
        {
            continue;
        }
        let name: String = src[at + 3..]
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if name.is_empty() {
            continue;
        }
        let line_start = src[..at].rfind('\n').map_or(0, |i| i + 1);
        let is_pub = src[line_start..at].contains("pub");
        // the body: from the first `{` after the signature to its match (a `;` first means no body)
        let Some(open) = src[at..].find(|c| c == '{' || c == ';').map(|i| at + i) else {
            continue;
        };
        if &src[open..open + 1] == ";" {
            continue;
        }
        let mut depth = 0usize;
        for (i, c) in src[open..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        out.push((name.clone(), is_pub, at..open + i + 1));
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// The innermost `fn` of `fns` whose body holds byte `at`.
fn enclosing(
    fns: &[(String, bool, std::ops::Range<usize>)],
    at: usize,
) -> Option<&(String, bool, std::ops::Range<usize>)> {
    fns.iter()
        .filter(|(_, _, r)| r.contains(&at))
        .min_by_key(|(_, _, r)| r.len())
}

/// Byte offsets of the word `w` in `src` outside `//` comments.
fn words(src: &str, w: &str) -> Vec<usize> {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    src.match_indices(w)
        .map(|(i, _)| i)
        .filter(|&i| {
            !src[..i].chars().next_back().is_some_and(ident)
                && !src[i + w.len()..].chars().next().is_some_and(ident)
        })
        .filter(|&i| {
            let line = &src[src[..i].rfind('\n').map_or(0, |k| k + 1)..i];
            !line.contains("//")
        })
        .collect()
}

#[test]
fn the_runtime_lifts_the_gate_in_one_private_place() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("crates/windjammer-runtime/src");
    let mut files = Vec::new();
    sources(&root, &mut files);
    let mut calls = Vec::new();
    let mut raises = Vec::new();
    for (file, src) in &files {
        let f = fns(src);
        for at in words(src, "bypass") {
            if src[..at].ends_with("fn ") {
                assert!(
                    src[..at].ends_with("pub(crate) fn "),
                    "{file}: `bypass` must stay crate-private"
                );
                continue;
            }
            if src[at + "bypass".len()..].starts_with('(') {
                calls.push((file.clone(), enclosing(&f, at).cloned()));
            }
        }
        // a change to the counter (`.set(`) on the gate's thread-local
        for (at, _) in src.match_indices("BYPASS.with(") {
            let call = &src[at..src[at..].find('\n').map_or(src.len(), |k| at + k)];
            if call.contains(".set(") {
                raises.push((file.clone(), enclosing(&f, at).map(|e| e.0.clone())));
            }
        }
    }
    // the one caller: `cap.rs` `through`, private, which runs a runtime operation after checking the value's own grant
    assert_eq!(
        calls.len(),
        1,
        "`caps::bypass` must have exactly one caller (cap.rs `through`): {calls:?}"
    );
    let (file, f) = &calls[0];
    let f = f.as_ref().expect("the caller of `bypass` is a function");
    assert!(file.ends_with("cap.rs") && f.0 == "through" && !f.1, "`caps::bypass` may be called only from the private `through` in cap.rs, not `{}` in {file}", f.0);
    // the counter moves only inside `bypass` and its restore guard
    assert_eq!(
        raises.len(),
        2,
        "the gate counter may change only in `caps::bypass`: {raises:?}"
    );
    assert!(
        raises.iter().all(|(file, f)| file.ends_with("caps.rs")
            && matches!(f.as_deref(), Some("bypass" | "drop"))),
        "{raises:?}"
    );
    let caps = std::fs::read_to_string(root.join("caps.rs")).unwrap();
    assert!(
        caps.contains("static BYPASS: Cell<u32> = const { Cell::new(0) };"),
        "the gate starts closed"
    );
}

#[test]
fn the_interpreter_moves_its_gate_counter_in_one_place() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/interpreter");
    let mut files = Vec::new();
    sources(&root, &mut files);
    let allowed = [
        "pub(crate) bypass: Rc<Cell<u32>>,",
        "bypass: Rc::new(Cell::new(0)),",
        "gate.bypass.get() > 0",
    ];
    let mut reads = 0;
    for (file, src) in &files {
        let f = fns(src);
        for at in words(src, "bypass") {
            if enclosing(&f, at).is_some_and(|e| e.0 == "cap_bypass") && file.ends_with("caps.rs") {
                continue; // the one place that raises and lowers it
            }
            let line_start = src[..at].rfind('\n').map_or(0, |k| k + 1);
            let line_end = src[at..].find('\n').map_or(src.len(), |k| at + k);
            let line = &src[line_start..line_end];
            let ok = allowed.iter().any(|a| line.contains(a));
            assert!(
                ok,
                "{file}: the gate counter is touched outside `Interpreter::cap_bypass`:\n{line}"
            );
            reads += usize::from(line.contains("gate.bypass.get() > 0"));
        }
    }
    assert!(
        reads >= 3,
        "the gate checks no longer read the counter: the scan is stale"
    );
}
