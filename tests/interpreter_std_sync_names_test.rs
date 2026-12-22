//! The `windjammer_runtime::sync` constructors and lock functions a compiled `use std::sync` program calls (`arc`, `mutex`,
//! `rwlock`, `arc_mutex`, `arc_rwlock`, `lock`, `try_lock`, `read`, `write`, `try_read`, `try_write`) run in the interpreter
//! with the results the compiled build gives: t-96311b. The `try_*` forms return `None` while the lock is held.

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::process::{Command, Stdio};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn run(name: &str, body: &str) -> (i32, String, String) {
    let scratch = Scratch::new(&format!("sync-names-{name}"));
    let p = scratch.join("main.wj");
    std::fs::write(&p, format!("use std::sync\n\nfn main() {{\n{body}\n}}\n")).unwrap();
    let o = Command::new(WJ)
        .args(["run", "--interpret", "--no-lint"])
        .arg(&p)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    (
        o.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&o.stdout).into(),
        String::from_utf8_lossy(&o.stderr).into(),
    )
}

#[test]
fn mutex_and_arc_mutex_lock_and_mutate() {
    let body = "    let m = sync::arc_mutex(1)\n    let g = sync::lock(m)\n    *g = *g + 41\n    drop(g)\n    let h = sync::lock(m)\n    println(\"${*h}\")\n    let plain = sync::mutex(5)\n    let p = sync::lock(plain)\n    println(\"${*p}\")";
    let (code, out, err) = run("mutex", body);
    assert_eq!((code, out.as_str()), (0, "42\n5\n"), "{err}");
}

#[test]
fn try_lock_is_none_while_held_and_some_after() {
    let body = "    let m = sync::mutex(7)\n    let g = sync::lock(m)\n    println(\"${sync::try_lock(m).is_none()}\")\n    drop(g)\n    println(\"${sync::try_lock(m).is_some()}\")";
    let (code, out, err) = run("try_lock", body);
    assert_eq!((code, out.as_str()), (0, "true\ntrue\n"), "{err}");
}

#[test]
fn rwlock_allows_shared_reads_and_one_writer() {
    let body = "    let l = sync::arc_rwlock(10)\n    let r1 = sync::read(l)\n    let r2 = sync::read(l)\n    println(\"${*r1 + *r2}\")\n    println(\"${sync::try_write(l).is_none()}\")\n    println(\"${sync::try_read(l).is_some()}\")\n    drop(r1)\n    drop(r2)\n    let w = sync::write(l)\n    *w = 3\n    println(\"${sync::try_read(l).is_none()}\")\n    drop(w)\n    println(\"${*sync::read(l)}\")\n    let a = sync::arc(9)\n    println(\"${*a}\")\n    let rw = sync::rwlock(1)\n    println(\"${*sync::read(rw)}\")";
    let (code, out, err) = run("rwlock", body);
    assert_eq!(
        (code, out.as_str()),
        (0, "20\ntrue\ntrue\ntrue\n3\n9\n1\n"),
        "{err}"
    );
}
