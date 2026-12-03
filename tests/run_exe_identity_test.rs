//! A compiled run executes the executable its own build produced (`cli::run_exe`), whatever other runs do between
//! that build and the exec. Same-named programs share the target tree; without `build_profile::own_bin_names` they
//! also shared the final executable path (`<profile>/<package>`), and one program's build replaced the other's.
//! Nothing here relies on a race: the other run is made to happen exactly between the build and the exec.

use std::path::{Path, PathBuf};
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

/// `<side>/app/main.wj`: a program whose package is named `app`.
fn app(root: &Path, side: &str, source: &str) -> PathBuf {
    let dir = root.join(side).join("app");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.wj"), source).unwrap();
    dir.join("main.wj")
}

fn run(cmd: &mut Command) -> String {
    let o = cmd.stdin(std::process::Stdio::null()).output().unwrap();
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn compiled(cache: &Path, source: &Path) -> Command {
    let mut c = Command::new(WJ);
    c.args(["run", "--compiled"]).arg(source).env("WJ_CARGO_TARGET_ROOT", cache);
    c
}

#[test]
fn same_named_programs_execute_different_files_and_keep_their_name() {
    let t = tempfile::tempdir().unwrap();
    let src = "use std::env\n\nfn main() {\n    println(env::args()[0])\n}\n";
    let (a, b) = (app(t.path(), "a", src), app(t.path(), "b", src));
    let (pa, pb) = (run(&mut compiled(t.path(), &a)), run(&mut compiled(t.path(), &b)));
    assert_ne!(pa, pb, "two programs, one executable path: a concurrent build of one replaces the other's");
    for p in [&pa, &pb] {
        assert_eq!(Path::new(p).file_stem().unwrap(), "app", "the program still sees its own name: {p}");
    }
    // the executable goes away with its run
    assert!(!Path::new(&pa).exists() && !Path::new(&pb).exists());
    // and the shared tree holds no final executable either one could have replaced
    let shared = t.path().join("cargo-target/shared/debug");
    assert!(!shared.join(format!("app{}", std::env::consts::EXE_SUFFIX)).exists(), "a fixed-name executable in {}", shared.display());
}

/// A whole run of program B happens between the build of A and the exec of A: after `cargo build` (a `cargo` on PATH),
/// and after cargo's own link step of a `cargo run` (cargo's runner hook, where the old code lost its executable).
#[cfg(unix)]
#[test]
fn another_programs_run_between_build_and_exec_cannot_change_the_output() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let a = app(root, "a", "fn main() {\n    println(\"prog_a\")\n}\n");
    let b = app(root, "b", "fn main() {\n    println(\"prog_b\")\n}\n");
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = |path: &Path, text: &str| {
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    let host = run(Command::new("rustc").arg("-vV"));
    let host = host.lines().find_map(|l| l.strip_prefix("host: ")).unwrap().to_uppercase().replace('-', "_");
    let runner_var = format!("CARGO_TARGET_{host}_RUNNER");
    let hook = root.join("hook.sh");
    script(&hook, &format!("#!/bin/sh\nunset {runner_var} T_HOOK\n\"$T_WJ\" run --compiled \"$T_B\" >>\"$T_LOG\" 2>&1 </dev/null\n"));
    script(
        &bin.join("cargo"),
        "#!/bin/sh\nPATH=\"$T_PATH\" cargo \"$@\"\ncode=$?\nif [ \"$1\" = build ] && [ -n \"$T_HOOK\" ]; then \"$T_HOOK\"; fi\nexit $code\n",
    );
    script(&root.join("runner.sh"), "#!/bin/sh\n\"$T_HOOK\"\nexec \"$@\"\n");
    let path = std::env::var("PATH").unwrap();
    let log = root.join("log");
    let out = run(compiled(root, &a)
        .env("T_PATH", &path)
        .env("PATH", format!("{}:{path}", bin.display()))
        .env("T_HOOK", &hook)
        .env("T_WJ", WJ)
        .env("T_B", &b)
        .env("T_LOG", &log)
        .env(runner_var, root.join("runner.sh")));
    let other = std::fs::read_to_string(&log).expect("the other program's run did not happen");
    assert!(other.contains("prog_b"), "the other program's run did not run its program: {other}");
    assert_eq!(out, "prog_a", "a compiled run executed another program's executable");
}

#[test]
fn a_later_build_of_the_edited_source_does_not_replace_an_earlier_runs_program() {
    use windjammer::cli::run::{build_native, Native, Output};
    let t = tempfile::tempdir().unwrap();
    let src = app(t.path(), "a", "fn main() {\n    println(\"before\")\n}\n");
    let build = || match build_native(&src, "rust", false, Output::default()).unwrap() {
        Native::Built(p) => p,
        _ => panic!("the build made no program"),
    };
    let first = build();
    std::fs::write(&src, "fn main() {\n    println(\"after\")\n}\n").unwrap();
    let second = build();
    assert_ne!(first.path(), second.path());
    assert_eq!(run(&mut second.command(&[])), "after", "a run must not print a result older than its build");
    assert_eq!(run(&mut first.command(&[])), "before", "a run executes the program of the source it built");
    // unchanged source: cargo has nothing to compile and the program is there again
    drop(second);
    assert_eq!(run(&mut build().command(&[])), "after");
    assert!(first.path().exists(), "another run removed the program of a run in progress");
}

#[test]
fn two_programs_share_the_artifacts_of_their_dependency() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let write = |rel: &str, text: &str| {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    write("exesharedcore/wj.toml", "[package]\nname = \"exesharedcore\"\nversion = \"0.1.0\"\nedition = \"2025\"\n\n[lib]\n\n[dependencies]\n");
    write("exesharedcore/src/mod.wj", "pub mod answer\npub use answer::answer\n");
    write("exesharedcore/src/answer.wj", "pub fn answer() -> int {\n    42\n}\n");
    for side in ["a", "b"] {
        write(
            &format!("{side}/app/wj.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2025\"\n\n[dependencies]\nexesharedcore = { path = \"../../exesharedcore\" }\n",
        );
        write(&format!("{side}/app/src/main.wj"), &format!("use exesharedcore::answer\n\nfn main() {{\n    println(\"{side} ${{answer()}}\")\n}}\n"));
        assert_eq!(run(&mut compiled(root, &root.join(side).join("app/src/main.wj"))), format!("{side} 42"));
    }
    // every copy cargo compiled, whatever the layout of the build directory
    fn rlibs(dir: &Path, out: &mut Vec<PathBuf>) {
        for p in std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()) {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            if p.is_dir() {
                rlibs(&p, out);
            } else if name.starts_with("libexesharedcore") && name.ends_with(".rlib") {
                out.push(p);
            }
        }
    }
    let mut found = Vec::new();
    rlibs(&root.join("cargo-target/shared"), &mut found);
    assert_eq!(found.len(), 1, "the dependency was compiled once per program: {found:?}");
}

/// `wj build` copies the executable out of the shared tree, where its path is the package name. Cargo is played by a
/// script that writes that path: the first build's cargo waits (bounded) for the second's to have written it too.
#[cfg(unix)]
#[test]
fn a_concurrent_build_of_a_same_named_program_cannot_replace_what_wj_build_publishes() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let cargo = bin.join("cargo");
    std::fs::write(
        &cargo,
        "#!/bin/sh\n[ \"$1\" = build ] || exit 0\nmkdir -p \"$CARGO_TARGET_DIR/debug\"\nexe=\"$CARGO_TARGET_DIR/debug/app\"\n\
         printf %s \"$T_SIDE\" >\"$exe\"\n: >\"$T_DIR/wrote_$T_SIDE\"\n\
         if [ \"$T_SIDE\" = first ]; then i=0; while [ ! -e \"$T_DIR/wrote_second\" ] && [ $i -lt 100 ]; do sleep 0.1; i=$((i+1)); done; fi\n\
         printf '{\"reason\":\"compiler-artifact\",\"executable\":\"%s\"}\\n' \"$exe\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&cargo, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let build = |side: &str| {
        let src = app(root, side, "fn main() {\n    println(\"x\")\n}\n");
        let out = src.with_file_name("out");
        let child = Command::new(WJ)
            .args(["build", "--no-lint", "-o"])
            .arg(&out)
            .arg(&src)
            .env("WJ_CARGO_TARGET_ROOT", root.join("cache"))
            .env("PATH", &path)
            .env("T_SIDE", side)
            .env("T_DIR", root)
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        (child, out.join("target/debug/app"))
    };
    let (mut first, first_exe) = build("first");
    for _ in 0..1200 {
        if root.join("wrote_first").exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let (mut second, second_exe) = build("second");
    assert!(first.wait().unwrap().success() && second.wait().unwrap().success());
    assert_eq!(std::fs::read_to_string(first_exe).unwrap(), "first", "`wj build` published another program's executable");
    assert_eq!(std::fs::read_to_string(second_exe).unwrap(), "second");
}

#[test]
fn only_run_work_directories_rename_their_executables() {
    use windjammer::cargo_cache::build_profile::{own_bin_names, program_name, run_workdir};
    let sections = "[lib]\nname = \"app\"\npath = \"lib.rs\"\n\n[[bin]]\nname = \"app\"\npath = \"main.rs\"\n\n[[bin]]\nname = \"tool\"\npath = \"tool.rs\"\n\n";
    let t = tempfile::tempdir().unwrap();
    assert_eq!(own_bin_names(t.path(), sections), sections, "`wj build` keeps the documented binary name");
    let dir = run_workdir(&app(t.path(), "a", ""));
    let own = own_bin_names(&dir, sections);
    let names: Vec<&str> = own.lines().filter_map(|l| l.strip_prefix("name = \"")?.strip_suffix('"')).collect();
    assert_eq!(names[0], "app", "the library keeps its name: {own}");
    for (renamed, name) in names[1..].iter().zip(["app", "tool"]) {
        assert_ne!(*renamed, name, "{own}");
        assert_eq!(program_name(&dir, renamed), name);
    }
}
