//! Cost of the `ecsf32` scaling kernel's shape in the interpreter (docs/design/interp-beat-node-plan.md section 7): an
//! array of structs with nested f32 fields, integrated each frame with `for p in mut v` and clamped with a `while`.
//!
//! - The writing loop runs as an index loop (counter `forwbdirect` once per call, `forwb` never), so it gets the
//!   machine code of the hand-written index loop (`resolved/formut.rs`, on by default).
//! - The steady time per entity-frame does not grow with the number of frames (10x the frames costs at most 1.6x
//!   per frame; the best of several runs, so a loaded machine only widens the margin it already has).
//! - The writing loop costs at most 2x its hand-written index-loop twin at the same size (the closure engine's
//!   write-back loop costs about 10-30x; same machine, same moment, so load cancels out).
//!
//! The two checks are mutation-checked here: with the lowering turned off (`WJ_FOR_MUT_LOWER=0`) the twin check must
//! fail, and a planted kernel whose per-frame work grows with the frame count must fail the growth check.

#[path = "common/mutant.rs"]
mod mutant;

use std::path::Path;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const ENTITIES: u32 = 1000;
const SMALL: u32 = 30;
const LARGE: u32 = 300;
const RUNS: usize = 5;
/// Per-unit steady cost at LARGE over SMALL. Flat is 1.0 or below (warm-up is paid at SMALL); the margin is for noise.
const MAX_GROWTH: f64 = 1.6;
/// The writing loop over its index-loop twin at LARGE.
const MAX_TWIN_RATIO: f64 = 2.0;

const HEAD: &str = "use std::time
struct Vec2 {
    x: f32,
    y: f32,
}

struct Entity {
    pos: Vec2,
    vel: Vec2,
    hp: f32,
    id: int,
}

fn make(n: int) -> Vec<Entity> {
    let mut v: Vec<Entity> = Vec::new()
    let mut i = 0
    while i < n {
        let px = (i % 97) as f32
        let py = (i % 89) as f32
        let vx = ((i % 7) as f32) * 0.25 - 0.75
        let vy = ((i % 5) as f32) * 0.5 - 1.0
        v.push(Entity { pos: Vec2 { x: px, y: py }, vel: Vec2 { x: vx, y: vy }, hp: 100.0, id: i })
        i += 1
    }
    v
}
";

/// The kernel's writing loop.
const INTEGRATE_FOR: &str = "
fn integrate(edit v: Vec<Entity>, dt: f32) {
    for p in mut v {
        p.pos.x += p.vel.x * dt
        p.pos.y += p.vel.y * dt
    }
}
";

/// The same loop written by hand as an index loop.
const INTEGRATE_WHILE: &str = "
fn integrate(edit v: Vec<Entity>, dt: f32) {
    let n = v.len()
    let mut i = 0
    while i < n {
        v[i].pos.x += v[i].vel.x * dt
        v[i].pos.y += v[i].vel.y * dt
        i += 1
    }
}
";

const TAIL: &str = "
fn bounce(edit v: Vec<Entity>) {
    let n = v.len()
    let mut i = 0
    while i < n {
        if v[i].pos.x > 96.0 {
            v[i].pos.x = 192.0 - v[i].pos.x
            v[i].vel.x = -v[i].vel.x
        }
        if v[i].pos.x < 0.0 {
            v[i].pos.x = -v[i].pos.x
            v[i].vel.x = -v[i].vel.x
        }
        if v[i].pos.y > 88.0 {
            v[i].pos.y = 176.0 - v[i].pos.y
            v[i].vel.y = -v[i].vel.y
        }
        if v[i].pos.y < 0.0 {
            v[i].pos.y = -v[i].pos.y
            v[i].vel.y = -v[i].vel.y
        }
        v[i].hp = v[i].hp * 0.9999
        i += 1
    }
}
";

/// The frame loop. The growing variant (the growth check's mutant) runs the frame's work `1 + f / 10` times in frame
/// `f`, the shape of a per-frame cost that grows with the frame count (a list that is appended to every frame and
/// walked every frame). Its per-unit cost at LARGE over SMALL is the ratio of mean pass counts, (1 + 14.5) / (1 + 1) =
/// 7.75x whatever share of the frame each function takes, so it fails MAX_GROWTH by more than 4x and a loaded machine or the warm-up
/// paid at SMALL cannot hide it. (A side computation that grows, the earlier mutant, was too cheap next to the frame's
/// work in machine code to show past x1.3: it measured how fast the side loop was, not whether the check sees growth.)
fn main_fn(frames: u32, growing: bool) -> String {
    let passes = if growing { "f / 10" } else { "0" };
    format!(
        "
fn main() {{
    let mut v = make({ENTITIES})
    let t0 = time::now_unix_nano()
    let mut f = 0
    while f < {frames} {{
        let mut r = 0
        while r <= {passes} {{
            integrate(edit v, 0.1)
            bounce(edit v)
            r += 1
        }}
        f += 1
    }}
    eprintln(\"STEADY_NS ${{time::now_unix_nano() - t0}}\")
    let mut sx: f32 = 0.0
    let mut sy: f32 = 0.0
    let mut sh: f32 = 0.0
    for p in v {{
        sx += p.pos.x
        sy += p.pos.y
        sh += p.hp
    }}
    println(\"${{(sx * 10.0) as i64}} ${{(sy * 10.0) as i64}} ${{sh as i64}}\")
}}
"
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Kernel {
    WritingLoop,
    IndexLoop,
    Growing,
}

fn program(k: Kernel, frames: u32) -> String {
    let integrate = match k {
        Kernel::WritingLoop | Kernel::Growing => INTEGRATE_FOR,
        Kernel::IndexLoop => INTEGRATE_WHILE,
    };
    format!("{HEAD}{integrate}{TAIL}{}", main_fn(frames, k == Kernel::Growing))
}

struct Run {
    stdout: String,
    stderr: String,
    steady_ns: u64,
}

/// Runs the program once, interpreted, with the environment's interpreter switches cleared and `env` set.
fn run_once(dir: &Path, k: Kernel, frames: u32, env: &[(&str, &str)]) -> Run {
    let file = dir.join(format!("k{}_{frames}.wj", k as u8));
    std::fs::write(&file, program(k, frames)).unwrap();
    let mut c = Command::new(WJ);
    c.args(["run", "--interpret", "--no-lint"]).arg(&file).current_dir(dir);
    mutant::Arm::NONE.apply(&mut c);
    for v in ["WJ_JIT", "WJ_JIT_DEBUG", "WJ_JIT_LOOP_HOT", "WJ_FOR_MUT_LOWER", "WJ_JIT_INLINE_STEP", "WJ_AGENT"] {
        c.env_remove(v);
    }
    for (k, v) in env {
        c.env(k, v);
    }
    let o = c.output().unwrap();
    let stdout = String::from_utf8_lossy(&o.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&o.stderr).into_owned();
    assert!(o.status.success(), "{} failed:\n{stdout}\n{stderr}", file.display());
    let steady_ns = stderr
        .lines()
        .find_map(|l| l.strip_prefix("STEADY_NS "))
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or_else(|| panic!("no STEADY_NS line:\n{stderr}"));
    Run { stdout, stderr, steady_ns }
}

/// The best steady time of `RUNS` runs, in ns per entity-frame.
fn per_unit(dir: &Path, k: Kernel, frames: u32, env: &[(&str, &str)]) -> f64 {
    let best = (0..RUNS).map(|_| run_once(dir, k, frames, env).steady_ns).min().unwrap();
    best as f64 / (f64::from(ENTITIES) * f64::from(frames))
}

fn counter(stderr: &str, name: &str) -> u64 {
    let line = stderr.lines().find_map(|l| l.strip_prefix("[fast] ")).unwrap_or_default();
    let w: Vec<&str> = line.split_whitespace().collect();
    w.chunks(2).find(|c| c.first() == Some(&name)).and_then(|c| c.get(1)?.parse().ok()).unwrap_or(0)
}

/// Growth of the per-unit cost from SMALL to LARGE frames, or the reason it is too high.
fn growth_check(dir: &Path, k: Kernel, env: &[(&str, &str)]) -> Result<f64, String> {
    let small = per_unit(dir, k, SMALL, env);
    let large = per_unit(dir, k, LARGE, env);
    let g = large / small;
    if g > MAX_GROWTH {
        return Err(format!("per entity-frame {small:.1} ns at {SMALL} frames, {large:.1} ns at {LARGE}: x{g:.2} > x{MAX_GROWTH}"));
    }
    Ok(g)
}

/// The writing loop over its index-loop twin at LARGE frames, or the reason it is too high.
fn twin_check(dir: &Path, env: &[(&str, &str)]) -> Result<f64, String> {
    let ours = per_unit(dir, Kernel::WritingLoop, LARGE, env);
    let twin = per_unit(dir, Kernel::IndexLoop, LARGE, env);
    let r = ours / twin;
    if r > MAX_TWIN_RATIO {
        return Err(format!("writing loop {ours:.1} ns per entity-frame, index-loop twin {twin:.1}: x{r:.2} > x{MAX_TWIN_RATIO}"));
    }
    Ok(r)
}

#[test]
fn the_writing_loop_runs_as_an_index_loop_with_the_twins_output() {
    let d = tempfile::TempDir::new().unwrap();
    let ours = run_once(d.path(), Kernel::WritingLoop, SMALL, &[("WJ_JIT_DEBUG", "1")]);
    let twin = run_once(d.path(), Kernel::IndexLoop, SMALL, &[]);
    assert_eq!(ours.stdout, twin.stdout, "the writing loop and its index-loop twin print different results");
    assert_eq!(counter(&ours.stderr, "forwbdirect"), u64::from(SMALL), "one index loop per call:\n{}", ours.stderr);
    assert_eq!(counter(&ours.stderr, "forwb"), 0, "no write-back loop:\n{}", ours.stderr);
}

#[test]
fn the_cost_per_entity_frame_does_not_grow_with_the_frames() {
    let d = tempfile::TempDir::new().unwrap();
    if let Err(e) = growth_check(d.path(), Kernel::WritingLoop, &[]) {
        panic!("{e}");
    }
}

#[test]
fn the_writing_loop_costs_what_its_index_loop_twin_costs() {
    let d = tempfile::TempDir::new().unwrap();
    if let Err(e) = twin_check(d.path(), &[]) {
        panic!("{e}");
    }
}

/// Mutation check of the twin check: the write-back loop (the lowering turned off) must fail it.
#[test]
fn the_twin_check_fails_with_the_lowering_off() {
    let d = tempfile::TempDir::new().unwrap();
    let r = twin_check(d.path(), &[("WJ_FOR_MUT_LOWER", "0")]);
    assert!(r.is_err(), "the write-back loop passed the twin check (x{:.2}): the check cannot see the regression", r.unwrap());
}

/// Mutation check of the growth check: a kernel whose per-frame work grows with the frame number must fail it.
#[test]
fn the_growth_check_fails_on_a_growing_kernel() {
    let d = tempfile::TempDir::new().unwrap();
    let r = growth_check(d.path(), Kernel::Growing, &[]);
    assert!(r.is_err(), "a growing kernel passed the growth check (x{:.2}): the check cannot see growth", r.unwrap());
}
