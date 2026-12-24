//! Reads of `/dev/stdin` are decided by the grant as the console (t-1e0d2f), in the interpreter and in the compiled
//! runtime, for `fs::read_to_string`, `fs::read` and `fs::read_bytes`. The program spells the path at run time, so
//! the runtime check (not the static one) is what is under test, and it reports what it read through a file write
//! (not console), so a read that was not stopped is visible. Also pins that `io::read_line` and a later `/dev/stdin`
//! read share one stdin buffer. Same code on every OS.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::process::{Command, Output, Stdio};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const DENY_CONSOLE: &str = "[capabilities]\nfs.read = [\"/dev/stdin\"]\nfs.write = [\"./**\"]\ndeny = [\"console\"]\n";
const ALLOW: &str = "[capabilities]\nfs.read = [\"/dev/stdin\"]\nfs.write = [\"./**\"]\n";
// the control without its fs.read grant: the program must not run at all, so the read in the control is the grant's doing
const NO_READ: &str = "[capabilities]\nfs.write = [\"./**\"]\n";

fn project(main: &str, caps: &str) -> Scratch {
    let d = Scratch::new("stdin-grant");
    std::fs::write(d.join("wj.toml"), format!("[package]\nname = \"p\"\nversion = \"0.1.0\"\n\n{caps}")).unwrap();
    std::fs::write(d.join("main.wj"), main).unwrap();
    d
}

/// Runs `wj run <mode> main.wj` in `d` with stdin taken from a file holding `input`.
fn run(d: &Scratch, mode: &str, input: &str) -> Output {
    std::fs::write(d.join("in.txt"), input).unwrap();
    Command::new(WJ)
        .args(["run", mode, "--no-lint", "main.wj"])
        .current_dir(&**d)
        .stdin(Stdio::from(std::fs::File::open(d.join("in.txt")).unwrap()))
        .env_remove("WJ_AGENT")
        .env_remove("WJ_ERROR_FORMAT")
        .env_remove("WJ_PROGRESS")
        .output()
        .unwrap()
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

/// `body` reads `/dev/stdin` through a path built at run time and writes what it got to `leak.txt`.
fn leaky(body: &str) -> String {
    format!("use std::fs\n\nfn join(a: string, b: string) -> string {{\n    a + b\n}}\n\nfn main() {{\n    let p = join(\"/dev/\", \"stdin\")\n{body}\n}}\n")
}

fn denied_and_granted(name: &str, main: &str, leaked: &str) {
    for mode in ["--interpret", "--compiled"] {
        // control: with the console granted the read happens and leaves its mark
        let d = project(main, ALLOW);
        let o = run(&d, mode, "secret");
        assert_eq!(o.status.code(), Some(0), "{name} {mode} control: {}", text(&o));
        assert_eq!(std::fs::read_to_string(d.join("leak.txt")).unwrap_or_default(), leaked, "{name} {mode} control");

        // the same control without the fs.read grant: refused, nothing written
        let d = project(main, NO_READ);
        let o = run(&d, mode, "secret");
        assert_ne!(o.status.code(), Some(0), "{name} {mode} without fs.read: {}", text(&o));
        assert!(text(&o).contains("fs.read"), "{name} {mode} without fs.read: {}", text(&o));
        assert!(!d.join("leak.txt").exists(), "{name} {mode} without fs.read: the read went through");

        // console denied: the read is refused before any byte is taken, so nothing is written
        let d = project(main, DENY_CONSOLE);
        let o = run(&d, mode, "secret");
        let t = text(&o);
        assert_eq!(o.status.code(), Some(126), "{name} {mode}: {t}");
        assert!(t.contains("capability denied") && t.contains("console"), "{name} {mode}: {t}");
        assert!(!d.join("leak.txt").exists(), "{name} {mode}: the read went through: {t}");
    }
}

#[test]
fn fs_read_to_string_of_dev_stdin_needs_the_console_grant() {
    let main = leaky("    let s = fs::read_to_string(p).unwrap_or(\"\")\n    let w = fs::write(\"leak.txt\", s)");
    denied_and_granted("read_to_string", &main, "secret");
}

#[test]
fn fs_read_of_dev_stdin_needs_the_console_grant() {
    let main = leaky("    let b = fs::read(p).unwrap_or(Vec::new())\n    let w = fs::write(\"leak.txt\", \"n=${b.len()}\")");
    denied_and_granted("read", &main, "n=6");
}

#[test]
fn fs_read_bytes_of_dev_stdin_needs_the_console_grant() {
    let main = leaky("    let b = fs::read_bytes(p).unwrap_or(Vec::new())\n    let w = fs::write(\"leak.txt\", \"n=${b.len()}\")");
    denied_and_granted("read_bytes", &main, "n=6");
}

/// `io::read_line()` takes one line, then a `/dev/stdin` read gets the rest: one shared stdin buffer. Before t-1e0d2f
/// the path was reopened by name, which gave "" on macOS (the buffer was lost) and the whole input again on Linux
/// (stdin a file, offset 0).
#[test]
fn dev_stdin_read_after_read_line_returns_the_remaining_lines() {
    let main = "use std::fs\nuse std::io\n\nfn main() {\n    let first = io::read_line().unwrap_or(\"\")\n    println(\"first=${first}\")\n    let rest = fs::read_to_string(\"/dev/stdin\").unwrap_or(\"\")\n    println(\"rest=[${rest}]\")\n}\n";
    for mode in ["--interpret", "--compiled"] {
        let d = project(main, "");
        let o = run(&d, mode, "one\ntwo\nthree\n");
        assert_eq!(o.status.code(), Some(0), "{mode}: {}", text(&o));
        assert_eq!(String::from_utf8_lossy(&o.stdout).replace("\r\n", "\n"), "first=one\nrest=[two\nthree\n]\n", "{mode}: {}", text(&o));
    }
}
