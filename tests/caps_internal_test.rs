// consumes: src/check/internal_std.rs, src/stdlib_surface/std_modules.rs, src/interpreter/builtins/std_caps_rt.rs, crates/windjammer-runtime/src/caps.rs
//! `std::caps` is internal to the runtime (ADR-0009): no program and no dependency may name it, under any spelling, in
//! any engine. Each case writes a guarded file into a fresh project whose grant does not cover it, then asks the run-time
//! gate to step aside around a read of that file. Every command must fail with WJ0006 and print nothing of the file.
//! The oracle is the exit status and the program's output, not the implementation.
//!
//! The second half fails if a gate-lifting builtin comes back: the interpreter's registry must resolve no such name,
//! and its own gate-lifting call sites may only run builtins, never a value the program supplies.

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
fn an_unknown_std_module_is_an_error() {
    let s = Scratch::new("caps-internal-unknown");
    let dir = s.path();
    write(&dir.join("main.wj"), "use std::no_such_std_module\n\nfn main() {\n    println(\"ran\")\n}\n");
    for args in [&["check", "main.wj"][..], &["run", "--interpret", "--no-lint", "main.wj"]] {
        let o = wj(args, dir);
        let t = text(&o);
        assert!(!o.status.success() && t.contains("WJ0006") && t.contains("no_such_std_module") && !t.contains("ran\n"), "`wj {}`:\n{t}", args.join(" "));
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
    let runtime = std::fs::read_to_string(root.join("crates/windjammer-runtime/src/caps.rs")).unwrap();
    assert!(runtime.contains("pub(crate) fn bypass"), "windjammer_runtime::caps::bypass must stay crate-private");
    assert!(!runtime.contains("pub fn bypass"), "windjammer_runtime::caps::bypass must stay crate-private");
}
