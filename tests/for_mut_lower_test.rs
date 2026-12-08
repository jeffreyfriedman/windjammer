//! `--for-mut-lower` (`src/interpreter/resolved/formut.rs`, soundness note
//! docs/design/interp-soundness/for-mut-lower.md): a writing loop `for p in mut v` whose body only updates float
//! fields of `p` with arithmetic that cannot fail runs as an index loop over `v`'s elements.
//!
//! - Firing gate: with the switch on, the accepted loops count `forwbdirect`; with it off they do not, and the refused
//!   loops never do (they keep counting `forwb`, the write-back loop).
//! - Parity: with the switch on, every program of the engine parity corpora prints what the walker prints, at the
//!   default hotness and with every loop entering machine code at its first iteration.
//! - Mutants (debug builds): each scan rule, left out, changes the output of a program that pins it.

#[path = "common/mutant.rs"]
mod mutant;

use mutant::Arm;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

#[derive(Debug, PartialEq)]
struct Out {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    code: Option<i32>,
}

struct Opts<'a> {
    engine: &'a str,
    lower: bool,
    loop_hot: Option<&'a str>,
    arm: Arm<'a>,
    debug: bool,
}

const WALKER: Opts = Opts { engine: "walker", lower: false, loop_hot: None, arm: Arm::NONE, debug: false };

/// How long a program may run before it is killed (its output is then marked `-9999`): a mutant can make a loop that
/// never ends, so there must be a limit, but a correct program must never meet it. The slowest corpus program is
/// `engine_parity/kmap_intdense_sweep.wj` on the walker (the walker is the slow arm of every parity comparison):
/// 43-44 s alone on the PC at fa1de90c1, which a 60 s limit left under a third of headroom, and a full-suite run
/// (several test binaries compiling and running at once) failed on it. The limit is a fixed multiple of that measured
/// time, not a bare number: `the_run_limit_leaves_twice_the_slowest_measured_walker_run_as_headroom` holds it there.
const SLOWEST_WALKER_RUN_S: u64 = 44;
const RUN_LIMIT: Duration = Duration::from_secs(4 * SLOWEST_WALKER_RUN_S);

/// Runs `program` (killed after `RUN_LIMIT`: a mutant can make a loop that never ends; its output is then marked as such).
fn run(program: &Path, cwd: &Path, o: &Opts) -> Out {
    let mut c = Command::new(WJ);
    c.args(["run", "--interpret", "--no-lint", "--deterministic-time", "--engine", o.engine]).arg(program).current_dir(cwd);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for v in ["WJ_JIT", "WJ_JIT_DEBUG", "WJ_JIT_LOOP_HOT", "WJ_FOR_MUT_LOWER"] {
        c.env_remove(v);
    }
    o.arm.apply(&mut c);
    // the lowering is on by default: the switch off is an explicit falsey value
    c.env("WJ_FOR_MUT_LOWER", if o.lower { "1" } else { "0" });
    if let Some(h) = o.loop_hot {
        c.env("WJ_JIT_LOOP_HOT", h);
    }
    if o.debug {
        c.env("WJ_JIT_DEBUG", "1");
    }
    let mut child = c.spawn().unwrap();
    // drain the pipes on threads so a chatty program cannot block on a full pipe
    let mut so = child.stdout.take().unwrap();
    let mut se = child.stderr.take().unwrap();
    let a = std::thread::spawn(move || {
        let mut b = Vec::new();
        std::io::Read::read_to_end(&mut so, &mut b).ok();
        b
    });
    let e = std::thread::spawn(move || {
        let mut b = Vec::new();
        std::io::Read::read_to_end(&mut se, &mut b).ok();
        b
    });
    let start = Instant::now();
    let code = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s.code();
        }
        if start.elapsed() > RUN_LIMIT {
            child.kill().ok();
            child.wait().ok();
            break Some(-9999);
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Out { stdout: a.join().unwrap(), stderr: e.join().unwrap(), code }
}

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn program(name: &str) -> PathBuf {
    root().join("tests/engine_parity").join(name)
}

fn count(o: &Out, name: &str) -> u64 {
    let err = String::from_utf8_lossy(&o.stderr);
    let line = err.lines().find_map(|l| l.strip_prefix("[fast] ")).unwrap_or_default().to_string();
    let w: Vec<&str> = line.split_whitespace().collect();
    w.chunks(2).find(|c| c.first() == Some(&name)).and_then(|c| c.get(1)?.parse().ok()).unwrap_or(0)
}

fn resolved(lower: bool) -> Opts<'static> {
    Opts { engine: "resolved", lower, loop_hot: Some("0"), arm: Arm::NONE, debug: true }
}

/// Program and the number of loops it runs as index loops with the switch on.
const FIRES: &[(&str, u64)] = &[
    // 40 `integrate` calls + `shape`; `none` and `one` (2 each); 5 `scale`; the local loop; `integrate` and the loop
    // over the shared elements; the 5 inner loops of `nested` (its outer loop holds a loop)
    ("for_mut_lower.wj", 40 + 1 + 2 + 2 + 5 + 1 + 2 + 5),
    ("forin_struct.wj", 12),
    ("for_mut_lower_refused.wj", 0),
    ("for_mut_lower_fault.wj", 0),
    ("for_mut_lower_other.wj", 0),
    ("for_mut_lower_local.wj", 1),
];

/// A correct program that is merely slow must not be mistaken for a hung one: the kill limit keeps at least twice the
/// slowest measured run as headroom (4x, so a loaded machine that doubles it still passes).
#[test]
fn the_run_limit_leaves_twice_the_slowest_measured_walker_run_as_headroom() {
    assert!(RUN_LIMIT >= Duration::from_secs(2 * SLOWEST_WALKER_RUN_S), "{RUN_LIMIT:?} is under 2x the slowest measured walker run ({SLOWEST_WALKER_RUN_S} s)");
}

#[test]
fn the_switch_lowers_exactly_the_accepted_loops() {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut problems = Vec::new();
    for (name, want) in FIRES {
        let p = program(name);
        let walker = run(&p, tmp.path(), &WALKER);
        let off = run(&p, tmp.path(), &resolved(false));
        let on = run(&p, tmp.path(), &resolved(true));
        if count(&off, "forwbdirect") != 0 {
            problems.push(format!("{name}: `forwbdirect` fired with the switch off"));
        }
        if count(&on, "forwbdirect") != *want {
            problems.push(format!("{name}: `forwbdirect` {} with the switch on, want {want}", count(&on, "forwbdirect")));
        }
        // the refused loops keep the write-back loop
        if *want == 0 && count(&on, "forwb") == 0 {
            problems.push(format!("{name}: no write-back loop ran with the switch on"));
        }
        for (tag, o) in [("off", &off), ("on", &on)] {
            if (&o.stdout, o.code) != (&walker.stdout, walker.code) {
                problems.push(format!("{name}: switch {tag} differs from the walker:\n{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// `nofast-forwbdirect` switches the path off: the firing gate above would then fail, and the output stays the walker's.
#[test]
#[cfg(debug_assertions)]
fn the_firing_gate_notices_the_disabled_path() {
    let tmp = tempfile::TempDir::new().unwrap();
    let p = program("for_mut_lower.wj");
    let walker = run(&p, tmp.path(), &WALKER);
    let runner = |a: Arm| run(&p, tmp.path(), &Opts { arm: a, ..resolved(true) });
    let lowers = |o: &Out| count(o, "forwbdirect") > 0;
    let o = mutant::killed("for_mut_lower.wj", "nofast-forwbdirect", &runner, ("index loops (`forwbdirect`)", &lowers), &|_, o| !lowers(o))
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((&o.stdout, o.code), (&walker.stdout, walker.code));
}

fn wj_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            wj_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "wj") {
            out.push(p);
        }
    }
}

fn corpus_parity(loop_hot: Option<&str>) {
    let tmp = tempfile::TempDir::new().unwrap();
    let mut programs = Vec::new();
    for d in ["tests/conformance_programs", "examples/verified", "tests/spec", "tests/engine_parity"] {
        wj_files(&root().join(d), &mut programs);
    }
    let on = Opts { engine: "resolved", lower: true, loop_hot, arm: Arm::NONE, debug: false };
    let mut diffs = Vec::new();
    let mut compared = 0;
    for p in &programs {
        let src = std::fs::read_to_string(p).unwrap_or_default();
        if !src.contains("fn main") || src.contains("stdin") {
            continue;
        }
        let a = run(p, tmp.path(), &WALKER);
        let b = run(p, tmp.path(), &on);
        compared += 1;
        if a != b {
            diffs.push(format!("{}:\n--- walker\n{}{}\n--- resolved, switch on\n{}{}", p.display(), String::from_utf8_lossy(&a.stdout), String::from_utf8_lossy(&a.stderr), String::from_utf8_lossy(&b.stdout), String::from_utf8_lossy(&b.stderr)));
        }
    }
    assert!(compared > 300, "too few programs compared: {compared}");
    assert!(diffs.is_empty(), "{} of {compared} programs differ with --for-mut-lower:\n{}", diffs.len(), diffs.join("\n=====\n"));
}

#[test]
fn with_the_switch_on_the_resolved_engine_matches_the_walker() {
    corpus_parity(None);
}

#[cfg(feature = "jit")]
#[test]
fn with_the_switch_on_eager_machine_code_loops_match_the_walker() {
    corpus_parity(Some("0"));
}

/// Each scan rule, left out, changes the output of the program that pins it (stdout, stderr or exit code), judged on a
/// run without it that prints what the walker prints and takes a `for mut` loop path (`forwb` or `forwbdirect`).
#[test]
#[cfg(debug_assertions)]
fn each_left_out_rule_changes_a_program() {
    const MUTANTS: &[(&str, &str)] = &[
        ("formutwhole", "for_mut_lower_refused.wj"),
        ("formutshadow", "for_mut_lower_refused.wj"),
        ("formutnest", "for_mut_lower_refused.wj"),
        ("formutexit", "for_mut_lower_refused.wj"),
        ("formutfault", "for_mut_lower_fault.wj"),
        ("formutother", "for_mut_lower_other.wj"),
        ("formutlocal", "for_mut_lower_local.wj"),
        ("formutbound", "for_mut_lower.wj"),
    ];
    let tmp = tempfile::TempDir::new().unwrap();
    let mut survivors = Vec::new();
    for (m, name) in MUTANTS {
        let p = program(name);
        let walker = run(&p, tmp.path(), &WALKER);
        let runner = |a: Arm| {
            let on = Opts { engine: "resolved", lower: true, loop_hot: None, arm: a, debug: false };
            (run(&p, tmp.path(), &on), a.is_baseline().then(|| run(&p, tmp.path(), &Opts { debug: true, ..on })))
        };
        let reach = |o: &(Out, Option<Out>)| o.0 == walker && o.1.as_ref().is_some_and(|d| count(d, "forwb") + count(d, "forwbdirect") > 0);
        let what = "the walker's output, and a `for mut` loop path counted";
        if let Err(e) = mutant::killed(name, m, &runner, (what, &reach), &|_, o| o.0 != walker) {
            survivors.push(e);
        }
    }
    assert!(survivors.is_empty(), "mutants the programs do not notice: {survivors:?}");
}
