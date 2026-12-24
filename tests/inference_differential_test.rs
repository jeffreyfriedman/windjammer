//! Differential / property harness for ownership, mutability, clone and width inference.
//!
//! Independent oracles (none of them is the code under test):
//!   1. `rustc` must accept the emitted Rust (borrow checker, move checker and type checker).
//!   2. The compiled program's stdout must equal the tree-walking interpreter's stdout
//!      (the interpreter has value semantics and no ownership inference).
//!   3. Each generated function has a usage template whose parameter modes follow from the rules in
//!      `docs/spec/inference.md`; the emitted signature must match.
//!
//! Programs come from a seeded generator (`WJ_INFER_SEEDS`, `WJ_INFER_SEED0`) and failures are
//! shrunk (drop calls, then functions) before being reported. Minimal repros of open divergences
//! live in `tests/inference_corpus/` and are listed in `.config/known-test-failures.txt`.
//! Programs that pin a liveness rule case by case (a move where it is the last use, a copy where it is not) live in
//! `tests/liveness_corpus/`: they hold copies on purpose, so they stay out of the convergence corpus and its meters.

//! consumes: tests/inference_corpus/*.wj
//! consumes: tests/liveness_corpus/*.wj

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::collections::HashSet;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

// ---------------------------------------------------------------------------------------------
// Seeded generator
// ---------------------------------------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
enum Ty {
    Vec,
    Bag,
    Cell,
    Str,
    Holder,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Ref,
    Mut,
    Owned,
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Mode::Ref => "&",
            Mode::Mut => "&mut",
            Mode::Owned => "owned",
        }
    }
}

/// A function template: signature, body, and the modes the spec requires for its parameters.
#[derive(Clone, Copy, Debug)]
struct Template {
    name: &'static str,
    params: &'static [(&'static str, Ty, Mode)],
    ret: Option<Ty>,
    body: &'static str,
}

const TEMPLATES: &[Template] = &[
    Template { name: "read_vec", params: &[("v", Ty::Vec, Mode::Ref)], ret: None, body: "v.len()" },
    Template { name: "read_bag", params: &[("b", Ty::Bag, Mode::Ref)], ret: None, body: "b.items.len()" },
    Template { name: "read_str", params: &[("s", Ty::Str, Mode::Ref)], ret: None, body: "s.len()" },
    Template { name: "mut_cell", params: &[("c", Ty::Cell, Mode::Mut)], ret: None, body: "c.n = c.n + 1\n    c.n" },
    Template { name: "push_bag", params: &[("b", Ty::Bag, Mode::Mut), ("s", Ty::Str, Mode::Owned)], ret: None, body: "b.items.push(s)\n    b.items.len()" },
    Template { name: "give_vec", params: &[("v", Ty::Vec, Mode::Owned)], ret: Some(Ty::Vec), body: "v" },
    Template { name: "give_bag", params: &[("b", Ty::Bag, Mode::Owned)], ret: Some(Ty::Bag), body: "b" },
    Template { name: "wrap_bag", params: &[("b", Ty::Bag, Mode::Owned), ("t", Ty::Str, Mode::Owned)], ret: Some(Ty::Holder), body: "Holder { bag: b, tag: t }" },
];

#[derive(Clone, Debug)]
struct Call {
    template: usize,
    /// Variable index per parameter (into the variable list of the matching type).
    args: Vec<usize>,
}

#[derive(Clone, Debug)]
struct Program {
    /// Variable declarations in order: (type, index within type).
    vars: Vec<Ty>,
    calls: Vec<Call>,
    /// Which templates are emitted as functions.
    templates: Vec<usize>,
}

fn var_name(ty: Ty, n: usize) -> String {
    let p = match ty {
        Ty::Vec => "v",
        Ty::Bag => "b",
        Ty::Cell => "c",
        Ty::Str => "s",
        Ty::Holder => "h",
    };
    format!("{p}{n}")
}

fn generate(seed: u64) -> Program {
    let mut rng = Rng(seed);
    let mut vars: Vec<Ty> = Vec::new();
    let mut counts = std::collections::HashMap::<Ty, usize>::new();
    let mut calls = Vec::new();
    let mut declare = |ty: Ty, vars: &mut Vec<Ty>| -> usize {
        let n = counts.entry(ty).or_insert(0);
        *n += 1;
        vars.push(ty);
        *n - 1
    };
    // Base values of each type exist up front so any call can be generated.
    for ty in [Ty::Vec, Ty::Bag, Ty::Cell, Ty::Str] {
        declare(ty, &mut vars);
    }
    let ncalls = 3 + rng.below(8);
    let mut pool: std::collections::HashMap<Ty, Vec<usize>> = std::collections::HashMap::new();
    for ty in [Ty::Vec, Ty::Bag, Ty::Cell, Ty::Str] {
        pool.insert(ty, vec![0]);
    }
    for _ in 0..ncalls {
        let t = rng.below(TEMPLATES.len());
        let tpl = &TEMPLATES[t];
        let mut args = Vec::new();
        for (_, ty, _) in tpl.params {
            let p = &pool[ty];
            args.push(p[rng.below(p.len())]);
        }
        if let Some(ret) = tpl.ret {
            let n = declare(ret, &mut vars);
            pool.entry(ret).or_default().push(n);
        }
        calls.push(Call { template: t, args });
    }
    let mut templates: Vec<usize> = calls.iter().map(|c| c.template).collect();
    templates.sort();
    templates.dedup();
    Program { vars, calls, templates }
}

fn ty_src(ty: Ty) -> &'static str {
    match ty {
        Ty::Vec => "Vec<int>",
        Ty::Bag => "Bag",
        Ty::Cell => "Cell",
        Ty::Str => "string",
        Ty::Holder => "Holder",
    }
}

fn render(p: &Program) -> String {
    let mut s = String::new();
    s.push_str("struct Cell { n: int, tag: string }\nstruct Bag { items: Vec<string>, name: string }\nstruct Holder { bag: Bag, tag: string }\n\n");
    for &t in &p.templates {
        let tpl = &TEMPLATES[t];
        let params: Vec<String> = tpl.params.iter().map(|(n, ty, _)| format!("{n}: {}", ty_src(*ty))).collect();
        let ret = match tpl.ret {
            Some(ty) => ty_src(ty).to_string(),
            None => "int".to_string(),
        };
        let ret = if tpl.name.starts_with("read_") || tpl.name == "mut_cell" || tpl.name == "push_bag" {
            "int".to_string()
        } else {
            ret
        };
        s.push_str(&format!("fn {}({}) -> {} {{\n    {}\n}}\n\n", tpl.name, params.join(", "), ret, tpl.body));
    }
    s.push_str("fn main() {\n");
    let mut seen = std::collections::HashMap::<Ty, usize>::new();
    // Declare base variables.
    let mut base_done: HashSet<Ty> = HashSet::new();
    for &ty in &p.vars {
        if matches!(ty, Ty::Holder) || base_done.contains(&ty) {
            continue;
        }
        base_done.insert(ty);
        let name = var_name(ty, 0);
        let init = match ty {
            Ty::Vec => "vec![1, 2, 3]".to_string(),
            Ty::Bag => "Bag { items: Vec::new(), name: \"bag\" }".to_string(),
            Ty::Cell => "Cell { n: 0, tag: \"cell\" }".to_string(),
            Ty::Str => "\"text\"".to_string(),
            Ty::Holder => unreachable!(),
        };
        let kw = if matches!(ty, Ty::Bag | Ty::Cell) { "let mut" } else { "let" };
        s.push_str(&format!("    {kw} {name} = {init}\n"));
        seen.insert(ty, 1);
    }
    let mut made = std::collections::HashMap::<Ty, usize>::new();
    let mut results = 0usize;
    for c in &p.calls {
        let tpl = &TEMPLATES[c.template];
        let args: Vec<String> = tpl.params.iter().zip(&c.args).map(|((_, ty, _), n)| var_name(*ty, *n)).collect();
        match tpl.ret {
            Some(rt) => {
                let n = made.entry(rt).or_insert(if matches!(rt, Ty::Holder) { 0 } else { 1 });
                let name = var_name(rt, *n);
                *n += 1;
                let kw = if matches!(rt, Ty::Bag) { "let mut" } else { "let" };
                s.push_str(&format!("    {kw} {name} = {}({})\n", tpl.name, args.join(", ")));
                let show = match rt {
                    Ty::Vec => format!("{name}.len()"),
                    Ty::Bag => format!("{name}.items.len()"),
                    Ty::Holder => format!("{name}.bag.items.len()"),
                    _ => name.clone(),
                };
                s.push_str(&format!("    println(\"${{{show}}}\")\n"));
            }
            None => {
                // Bound through a `let`: a call written directly inside `${}` hits the open
                // divergence D-NUM-INTERP-CALL (covered by tests/inference_corpus/interp_call_width.wj).
                results += 1;
                let name = format!("r{results}");
                s.push_str(&format!("    let {name} = {}({})\n", tpl.name, args.join(", ")));
                s.push_str(&format!("    println(\"${{{name}}}\")\n"));
            }
        }
    }
    // Observe final state of every base variable.
    s.push_str("    println(\"${v0.len()} ${b0.items.len()} ${c0.n} ${s0.len()}\")\n}\n");
    s
}

// ---------------------------------------------------------------------------------------------
// Running the oracles
// ---------------------------------------------------------------------------------------------

fn wj() -> &'static str {
    env!("CARGO_BIN_EXE_wj")
}

struct Out {
    ok: bool,
    stdout: String,
    stderr: String,
}

fn run(mut cmd: Command, limit: Duration) -> Out {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Out { ok: false, stdout: String::new(), stderr: e.to_string() },
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() > limit => {
                let _ = child.kill();
                break;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => break,
        }
    }
    match child.wait_with_output() {
        Ok(o) => Out {
            ok: o.status.success(),
            stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
        },
        Err(e) => Out { ok: false, stdout: String::new(), stderr: e.to_string() },
    }
}

#[derive(Debug)]
enum Failure {
    CompileWj(String),
    Rustc(String),
    Mismatch { interp: String, compiled: String },
    Signature(String),
    InterpFailed(String),
}

impl Failure {
    fn class(&self) -> &'static str {
        match self {
            Failure::CompileWj(_) => "wj-compile",
            Failure::Rustc(_) => "rustc-rejects",
            Failure::Mismatch { .. } => "output-differs",
            Failure::Signature(_) => "signature-mode",
            Failure::InterpFailed(_) => "interp-failed",
        }
    }
}

fn check_source(
    src: &str,
    dir: &Path,
    expect: &[(String, Vec<(String, Mode)>)],
    use_interpreter: bool,
) -> Result<(), Failure> {
    check_source_env(src, dir, expect, use_interpreter, &[]).map(|_| ())
}

/// [`check_source`] with extra environment for the compiler; returns the emitted Rust.
fn check_source_env(
    src: &str,
    dir: &Path,
    expect: &[(String, Vec<(String, Mode)>)],
    use_interpreter: bool,
    env: &[(&str, &str)],
) -> Result<String, Failure> {
    std::fs::create_dir_all(dir).unwrap();
    let wj_file = dir.join("prog.wj");
    std::fs::write(&wj_file, src).unwrap();
    let out_dir = dir.join("out");
    let _ = std::fs::remove_dir_all(&out_dir);
    let b = run(
        {
            let mut c = Command::new(wj());
            c.args(["build"]).arg(&wj_file).args(["--no-cargo", "--no-lint", "--quiet", "-o"]).arg(&out_dir);
            c.envs(env.iter().copied());
            c
        },
        Duration::from_secs(120),
    );
    let rs = out_dir.join("prog.rs");
    if !b.ok || !rs.exists() {
        return Err(Failure::CompileWj(format!("{}{}", b.stdout, b.stderr)));
    }
    let rust = std::fs::read_to_string(&rs).unwrap();
    // Oracle 3: signature modes.
    if let Some(file) = windjammer::ir::explain::emitted::parse_emitted(&rust) {
        for (f, params) in expect {
            let Some(e) = file.fns.get(f) else { continue };
            for (pname, want) in params {
                let got = e.params.iter().find(|p| &p.name == pname).map(|p| p.mode.label());
                if got != Some(want.label()) {
                    return Err(Failure::Signature(format!(
                        "fn {f} param {pname}: spec says {}, emitted {:?}",
                        want.label(),
                        got
                    )));
                }
            }
        }
    }
    // Oracle 1: rustc.
    let bin = dir.join("prog_bin");
    let rc = run(
        {
            let mut c = Command::new("rustc");
            c.args(["--edition", "2021", "-A", "warnings", "-o"]).arg(&bin).arg(&rs);
            c
        },
        Duration::from_secs(180),
    );
    if !rc.ok {
        let first: String = rc.stderr.lines().filter(|l| l.starts_with("error")).take(3).collect::<Vec<_>>().join(" | ");
        return Err(Failure::Rustc(first));
    }
    // Oracle 2: interpreter vs compiled output.
    if !use_interpreter {
        return Ok(rust);
    }
    let compiled = run(Command::new(&bin), Duration::from_secs(20));
    let interp = run(
        {
            let mut c = Command::new(wj());
            c.args(["run", "--interpret"]).arg(&wj_file);
            c
        },
        Duration::from_secs(60),
    );
    if !interp.ok {
        return Err(Failure::InterpFailed(interp.stderr));
    }
    let interp_out: String = interp.stdout.lines().filter(|l| !l.starts_with("Interpreting ")).collect::<Vec<_>>().join("\n");
    let compiled_out = compiled.stdout.lines().collect::<Vec<_>>().join("\n");
    if interp_out.trim() != compiled_out.trim() {
        return Err(Failure::Mismatch { interp: interp_out, compiled: compiled_out });
    }
    Ok(rust)
}

fn expectations(p: &Program) -> Vec<(String, Vec<(String, Mode)>)> {
    p.templates
        .iter()
        .map(|&t| {
            let tpl = &TEMPLATES[t];
            (tpl.name.to_string(), tpl.params.iter().map(|(n, _, m)| (n.to_string(), *m)).collect())
        })
        .collect()
}

fn run_program(p: &Program, dir: &Path) -> Result<(), Failure> {
    check_source(&render(p), dir, &expectations(p), true)
}

/// Greedy shrinker: remove calls one at a time, then keep the smallest program with the same failure class.
fn shrink(p: &Program, class: &str, dir: &Path) -> Program {
    let mut cur = p.clone();
    let mut changed = true;
    while changed {
        changed = false;
        for i in (0..cur.calls.len()).rev() {
            let mut cand = cur.clone();
            cand.calls.remove(i);
            // Variables produced by the removed call may be referenced later: skip such candidates.
            if !renders_consistently(&cand) {
                continue;
            }
            cand.templates = {
                let mut t: Vec<usize> = cand.calls.iter().map(|c| c.template).collect();
                t.sort();
                t.dedup();
                t
            };
            if let Err(f) = run_program(&cand, &dir.join("shrink")) {
                if f.class() == class {
                    cur = cand;
                    changed = true;
                    break;
                }
            }
        }
    }
    cur
}

/// A candidate is consistent if every variable a call reads was declared by an earlier call.
fn renders_consistently(p: &Program) -> bool {
    let mut made: std::collections::HashMap<Ty, usize> = std::collections::HashMap::new();
    for c in &p.calls {
        let tpl = &TEMPLATES[c.template];
        for ((_, ty, _), n) in tpl.params.iter().zip(&c.args) {
            let base = if matches!(ty, Ty::Holder) { 0 } else { 1 };
            if *n >= base && *n >= base + made.get(ty).copied().unwrap_or(0) {
                return false;
            }
        }
        if let Some(rt) = tpl.ret {
            *made.entry(rt).or_insert(0) += 1;
        }
    }
    true
}

fn work_dir(_name: &str) -> Scratch {
    let d = Scratch::new("infer");
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn env_u64(k: &str, d: u64) -> u64 {
    std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d)
}

// ---------------------------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------------------------

#[test]
fn generator_is_deterministic_and_well_formed() {
    for seed in 0..50 {
        let a = render(&generate(seed));
        let b = render(&generate(seed));
        assert_eq!(a, b, "seed {seed} not deterministic");
        assert!(renders_consistently(&generate(seed)), "seed {seed} references an undeclared variable");
    }
    assert_ne!(render(&generate(1)), render(&generate(2)));
}

#[test]
fn shrinker_precondition_rejects_dangling_references() {
    // give_vec then read_vec on its result; removing the producer must be rejected.
    let p = Program {
        vars: vec![Ty::Vec, Ty::Vec],
        calls: vec![
            Call { template: 5, args: vec![0] },
            Call { template: 0, args: vec![1] },
        ],
        templates: vec![0, 5],
    };
    assert!(renders_consistently(&p));
    let mut q = p.clone();
    q.calls.remove(0);
    assert!(!renders_consistently(&q));
}

/// The property: generated programs compile under rustc, agree with the interpreter and
/// have the parameter modes the spec prescribes.
#[test]
fn generated_programs_satisfy_inference_oracles() {
    let n = env_u64("WJ_INFER_SEEDS", 6);
    let first = env_u64("WJ_INFER_SEED0", 1);
    let mut failures = Vec::new();
    for seed in first..first + n {
        let p = generate(seed);
        let dir = work_dir(&format!("s{seed}"));
        if let Err(f) = run_program(&p, &dir) {
            let small = shrink(&p, f.class(), &dir);
            failures.push(format!(
                "seed {seed}: {} ({:?})\n--- minimal program ---\n{}",
                f.class(),
                f,
                render(&small)
            ));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
    assert!(failures.is_empty(), "{} failing seed(s):\n{}", failures.len(), failures.join("\n"));
}

// ---------------------------------------------------------------------------------------------
// Corpus of minimal repros for open divergences (see docs/spec/inference-divergences.md).
// Each is expected to pass once its divergence is fixed; until then it is listed in
// .config/known-test-failures.txt.
// ---------------------------------------------------------------------------------------------

fn corpus_check(name: &str) {
    corpus_check_with(name, true)
}

/// Closure calls currently evaluate to `None` in the interpreter (separate stream), so the
/// closure repros are judged by rustc alone.
fn corpus_check_with(name: &str, use_interpreter: bool) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inference_corpus").join(format!("{name}.wj"));
    let src = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let dir = work_dir(name);
    let r = check_source(&src, &dir, &[], use_interpreter);
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(f) = r {
        panic!("corpus `{name}` fails oracle {}: {:?}", f.class(), f);
    }
}

#[test]
fn corpus_for_accumulator_width_matches_element_width() {
    corpus_check("for_accumulator_width");
}

/// MOVE-LAST-USE (C6): the liveness fact decides; the last use of an owned binding moves and every
/// earlier owned use that is followed by another use clones. Oracles: rustc (borrow checker) and
/// interpreter-vs-compiled output, plus the clone count in the emitted Rust.
#[test]
fn corpus_last_use_moves_and_earlier_uses_clone() {
    let name = "move_at_last_use";
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inference_corpus").join(format!("{name}.wj"));
    let src = std::fs::read_to_string(&path).unwrap();
    let dir = work_dir(name);
    let r = check_source_env(&src, &dir, &[], true, &[]);
    let _ = std::fs::remove_dir_all(&dir);
    let rust = r.unwrap_or_else(|f| panic!("corpus `{name}` fails oracle {}: {:?}", f.class(), f));
    // (`take` reads only a Copy field, so it borrows `It`: no clone is needed for `it` or `looped`.)
    // `b` after a `&mut` call and `k` after an owned push are moved at their last use.
    assert!(rust.contains("wrap(b,") && rust.contains("self.touch(k)"), "{rust}");
    // CLOS-MOVE-CAPTURE: `k` is read after the `retain` closure, so the closure borrows it.
    assert!(rust.contains("retain(|x|"), "{rust}");
}

/// CLONE-BORROWED-TO-OWNED (C6): the solver's per-site fact decides the getter clones.
#[test]
fn corpus_returned_field_of_borrowed_receiver_is_cloned_once() {
    let name = "returned_field_of_borrowed_receiver";
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inference_corpus").join(format!("{name}.wj"));
    let src = std::fs::read_to_string(&path).unwrap();
    let dir = work_dir(name);
    let r = check_source_env(&src, &dir, &[], true, &[]);
    let _ = std::fs::remove_dir_all(&dir);
    let rust = r.unwrap_or_else(|f| panic!("corpus `{name}` fails oracle {}: {:?}", f.class(), f));
    // `title` and the `return` in `label`: two clones; the Copy `level` and owned `q.title`: none.
    assert_eq!(rust.matches("self.title.clone()").count(), 2, "{rust}");
    assert!(!rust.contains("self.level.clone()") && !rust.contains("q.title.clone()"), "{rust}");
}

/// C6: moves inside nested blocks (an `if` body, a loop body, a `match` arm) get the clone their own
/// liveness asks for, whatever statement index the analyzer gave them.
#[test]
fn corpus_nested_block_moves_are_decided_per_site() {
    let name = "nested_block_move_sites";
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inference_corpus").join(format!("{name}.wj"));
    let src = std::fs::read_to_string(&path).unwrap();
    let dir = work_dir(name);
    let r = check_source_env(&src, &dir, &[], true, &[]);
    let _ = std::fs::remove_dir_all(&dir);
    let rust = r.unwrap_or_else(|f| panic!("corpus `{name}` fails oracle {}: {:?}", f.class(), f));
    // `w` and `u` are not read after their nested move: no clone. `v` is read after the loop and in the
    // next iteration: cloned at the move.
    assert!(rust.contains("keep(w)") && rust.contains("keep(u)"), "{rust}");
    assert!(rust.contains("keep(v.clone())"), "{rust}");
}

/// C6 partial moves: a field read into a struct literal is copied when its struct is read again
/// afterwards (`let mut next = proposal`), and moves when the struct is not.
#[test]
fn corpus_partial_move_then_whole_value_copies_the_field() {
    let name = "partial_move_then_whole";
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inference_corpus").join(format!("{name}.wj"));
    let src = std::fs::read_to_string(&path).unwrap();
    let dir = work_dir(name);
    let r = check_source_env(&src, &dir, &[], true, &[]);
    let _ = std::fs::remove_dir_all(&dir);
    let rust = r.unwrap_or_else(|f| panic!("corpus `{name}` fails oracle {}: {:?}", f.class(), f));
    assert!(rust.contains("proposal_id: proposal.id.clone()"), "{rust}");
    assert!(rust.contains("proposal_id: proposal.note,") || rust.contains("proposal_id: proposal.note "), "{rust}");
}

/// C6 loops: a value an `if` expression picks inside a nested loop is read again on the next iteration,
/// so the branch copies it (was a move: rustc E0382 on the next pass).
#[test]
fn corpus_loop_if_arm_copies_a_value_read_next_iteration() {
    let name = "loop_if_arm_reuse";
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inference_corpus").join(format!("{name}.wj"));
    let src = std::fs::read_to_string(&path).unwrap();
    let dir = work_dir(name);
    let r = check_source_env(&src, &dir, &[], true, &[]);
    let _ = std::fs::remove_dir_all(&dir);
    let rust = r.unwrap_or_else(|f| panic!("corpus `{name}` fails oracle {}: {:?}", f.class(), f));
    assert!(rust.contains("base.clone()") && rust.contains("test.clone()"), "{rust}");
}

/// The emitted Rust of `tests/liveness_corpus/if_condition_read_then_arm_move.wj`, after it passed rustc and
/// printed what the interpreter prints (checked once for the tests below).
fn if_condition_corpus() -> &'static str {
    static RUST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    RUST.get_or_init(|| {
        let name = "if_condition_read_then_arm_move";
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/liveness_corpus")
            .join(format!("{name}.wj"));
        let src = std::fs::read_to_string(&path).unwrap();
        let dir = work_dir(name);
        let r = check_source_env(&src, &dir, &[], true, &[]);
        let _ = std::fs::remove_dir_all(&dir);
        r.unwrap_or_else(|f| panic!("corpus `{name}` fails oracle {}: {:?}", f.class(), f))
    })
}

/// The emitted text of `fn name` (up to the next top-level `fn`).
fn emitted_fn<'a>(rust: &'a str, name: &str) -> &'a str {
    let start = rust
        .find(&format!("fn {name}("))
        .unwrap_or_else(|| panic!("no fn {name} in:\n{rust}"));
    let rest = &rust[start..];
    let end = rest[1..]
        .find("\nfn ")
        .or_else(|| rest[1..].find("\npub fn "))
        .map_or(rest.len(), |i| i + 1);
    &rest[..end]
}

/// MOVE-LAST-USE (C6): `let s = if !snap.is_empty() { pack(snap) } else { .. }` moves `snap` in the arm. The
/// condition read it, but a condition is a `bool` and `s` borrows nothing from it; it was `pack(snap.clone())`
/// although the same `if` without a binding moved.
#[test]
fn corpus_if_condition_read_then_arm_move_is_a_move() {
    let rust = if_condition_corpus();
    for f in [
        "cond_read_then_move",
        "declared_in_the_loop",
        "else_if_chain",
        "compound_condition_in_a_while",
    ] {
        let body = emitted_fn(rust, f);
        assert!(
            body.contains("pack(snap)") && !body.contains(".clone()"),
            "{f} must move at the last use:\n{body}"
        );
    }
}

/// CLONE-USE-AFTER-MOVE: the arm copies when the value is read after the `if`.
#[test]
fn corpus_if_condition_read_then_arm_move_copies_when_read_after_the_if() {
    let body = emitted_fn(if_condition_corpus(), "read_after_the_if");
    assert!(
        body.contains("pack(snap.clone())") && !body.contains("pack(snap)"),
        "{body}"
    );
}

/// The arm copies inside a loop the binding outlives: the next pass tests and moves it again.
#[test]
fn corpus_if_condition_read_then_arm_move_copies_in_a_loop_the_binding_outlives() {
    let body = emitted_fn(if_condition_corpus(), "moved_in_a_loop");
    assert!(
        body.contains("pack(snap.clone())") && !body.contains("pack(snap)"),
        "{body}"
    );
}

/// The arm copies when the sibling arm reassigns the binding and it is read after the `if`.
#[test]
fn corpus_if_condition_read_then_arm_move_copies_when_the_other_arm_reassigns() {
    let body = emitted_fn(if_condition_corpus(), "reassigned_in_the_other_arm");
    assert!(
        body.contains("pack(snap.clone())") && !body.contains("pack(snap)"),
        "{body}"
    );
}

/// The arm copies when a closure that captured the binding is called after the `if`.
#[test]
fn corpus_if_condition_read_then_arm_move_copies_when_a_closure_captured_it() {
    let body = emitted_fn(if_condition_corpus(), "captured_by_a_closure_called_later");
    assert!(
        body.contains("pack(snap.clone())") && !body.contains("pack(snap)"),
        "{body}"
    );
}

/// The arm copies while a borrow taken before the `if` is read after it (a move would be E0505).
#[test]
fn corpus_if_condition_read_then_arm_move_copies_while_an_earlier_borrow_is_live() {
    let body = emitted_fn(if_condition_corpus(), "borrowed_before_and_read_later");
    assert!(
        body.contains("pack(snap.clone())") && !body.contains("pack(snap)"),
        "{body}"
    );
}

/// Only the condition is exempt: a borrow taken in an arm is the value of the `if`, so the binding it
/// initializes keeps the source alive and a later move of the source copies (a move would be E0505).
#[test]
fn corpus_if_arm_borrow_keeps_the_value_alive_for_a_later_move() {
    let body = emitted_fn(
        if_condition_corpus(),
        "arm_value_borrows_what_the_condition_read",
    );
    assert!(
        body.contains("pack(v.clone())") && !body.contains("pack(v)"),
        "{body}"
    );
}

/// Partial moves follow the same fact (`field_copy_sites`): a field moved in an arm after the condition read
/// its struct moves when the struct is not read again, and is copied when it is.
#[test]
fn corpus_if_condition_read_then_arm_field_move_copies_only_when_the_struct_is_read_again() {
    let rust = if_condition_corpus();
    let body = emitted_fn(rust, "field_moved_after_the_condition_read");
    assert!(
        body.contains("Entry { id: p.id }") && !body.contains(".clone()"),
        "{body}"
    );
    let body = emitted_fn(rust, "field_moved_then_the_struct_is_read");
    assert!(
        body.contains("Entry { id: p.id.clone() }") && body.contains("let q = p;"),
        "{body}"
    );
}

/// A match guard, nested `if`s, two moving arms, a reassignment or a shadowing binding after the `if`, an arm
/// that is the binding itself, an `if` as a loop's iterable and a move on a path that leaves the function: the
/// emitted Rust passes rustc and prints what the interpreter prints (how many copies it makes is not pinned).
#[test]
fn corpus_if_condition_read_then_arm_move_shapes_build_and_agree_with_the_interpreter() {
    let rust = if_condition_corpus();
    for f in [
        "reassigned_after_the_if",
        "shadowed_after_the_if",
        "match_guard_reads_then_arm_moves",
        "nested_ifs",
        "both_arms_move",
        "arm_is_the_binding",
        "if_as_an_iterable",
        "early_return_in_a_loop",
        "condition_reads_a_field",
    ] {
        assert!(!emitted_fn(rust, f).is_empty());
    }
}

/// Mutation check for the corpus above: with every read a last use, the copies it needs are gone and rustc
/// rejects the result. If this passes, the corpus cannot see a liveness that drops a needed copy.
#[test]
fn mutation_always_move_liveness_is_rejected_on_the_if_condition_corpus() {
    let name = "if_condition_read_then_arm_move";
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/liveness_corpus")
        .join(format!("{name}.wj"));
    let src = std::fs::read_to_string(&path).unwrap();
    let dir = work_dir("if_condition_read_then_arm_move_mutant");
    let r = check_source_env(
        &src,
        &dir,
        &[],
        true,
        &[("WJ_LIVENESS_MUTATION", "always-move")],
    );
    let _ = std::fs::remove_dir_all(&dir);
    match r {
        Err(Failure::Rustc(e)) => assert!(e.contains("E0382") || e.contains("E0505"), "{e}"),
        other => panic!(
            "always-move liveness was not rejected by rustc: {:?}",
            other.map(|_| ())
        ),
    }
}

/// Mutation check: a deliberately wrong liveness (every read is a last use, so everything
/// moves) must be caught by the oracles. If this passes the gates cannot see liveness bugs.
#[test]
fn mutation_always_move_liveness_is_rejected() {
    let name = "move_at_last_use";
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/inference_corpus").join(format!("{name}.wj"));
    let src = std::fs::read_to_string(&path).unwrap();
    let dir = work_dir("move_at_last_use_mutant");
    let r = check_source_env(&src, &dir, &[], true, &[("WJ_LIVENESS_MUTATION", "always-move")]);
    let _ = std::fs::remove_dir_all(&dir);
    match r {
        Err(Failure::Rustc(e)) => assert!(e.contains("E0382") || e.contains("E0505"), "{e}"),
        other => panic!("always-move liveness was not rejected by rustc: {:?}", other.map(|_| ())),
    }
}

#[test]
fn corpus_string_literal_variable_moved_then_used() {
    corpus_check("string_literal_move_then_use");
}

#[test]
fn corpus_closure_len_arithmetic_width() {
    corpus_check_with("closure_len_width", false);
}

#[test]
fn corpus_closure_mutating_capture_is_mutable() {
    corpus_check_with("closure_mut_capture", false);
}

#[test]
fn corpus_explicit_ref_pin_is_not_double_borrowed() {
    corpus_check("pin_ref_vec");
}

#[test]
fn corpus_unsuffixed_integer_literal_defaults_to_int() {
    corpus_check("default_int_literal");
}

#[test]
fn corpus_call_inside_interpolation_constrains_literal_width() {
    corpus_check("interp_call_width");
}

#[test]
fn corpus_int_accumulator_over_int_fields_is_not_truncated_to_i32() {
    corpus_check("int_accumulator_field_width");
}

#[test]
fn corpus_unsuffixed_literal_follows_typed_operand_in_nested_arithmetic() {
    // Expected output (hand-derived): f(3)=7, g(5,2,100)=11+3+100-3+10=121, h(4)=1+8-1=8.
    corpus_check("mixed_typed_literal_width");
}

#[test]
fn corpus_len_into_declared_int() {
    // Expected output: 12 (3 + 3 + 3 + 3).
    corpus_check("len_into_declared_int");
}

#[test]
fn corpus_for_range_loop_var_width() {
    corpus_check("for_range_loop_var_width");
}

/// The right operand of a user operator impl (`impl Mul<f32>`) when the left operand is an operator expression, a
/// field of a local or a method result. Expected output: `2 3 200 3`.
#[test]
fn corpus_operator_impl_compound_lhs_width() {
    corpus_check("operator_impl_compound_lhs_width");
}

/// `assert_eq` / `assert_ne` compare two values of one type: the literal takes the other operand's width.
#[test]
fn corpus_assert_eq_operands_one_width() {
    corpus_check("assert_eq_operands_one_width");
}

/// A counter rebound to `line.parse::<int>()` in a loop over `text.lines()`. Expected output: `4 17`.
#[test]
fn corpus_loop_line_parse_rebound_width() {
    corpus_check("loop_line_parse_rebound_width");
}

/// A step chosen by an `if` over literals (one negated) added to an `i32` field read through a local `Vec`.
#[test]
fn corpus_signed_step_from_if_literals_width() {
    corpus_check("signed_step_from_if_literals_width");
}

/// A `Vec::new()` local filled by `push` of a user type: `(pts[a] + pts[b]) * 0.5` takes the operator impl's `f32`.
/// Expected output: `2 4`.
#[test]
fn corpus_vec_new_push_element_operator_width() {
    corpus_check("vec_new_push_element_operator_width");
}

/// A literal in the `None` arm beside a field of the `Some(r)` binding, and a running minimum over field reads.
#[test]
fn corpus_match_payload_field_width() {
    corpus_check("match_payload_field_width");
}

/// Generated gate: random arithmetic over typed parameters (i32/u32/u8/i64), unsuffixed literals and
/// casts must be accepted by rustc (the oracle). Compile-only: the values may overflow at runtime.
#[test]
fn generated_mixed_width_arithmetic_is_accepted_by_rustc() {
    let n = env_u64("WJ_INFER_SEEDS", 6).max(8);
    let first = env_u64("WJ_INFER_SEED0", 1);
    let tys = [("i32", "pi"), ("u32", "pu"), ("u8", "pb"), ("i64", "pl")];
    fn gen(rng: &mut Rng, ty: usize, depth: usize, tys: &[(&str, &str); 4]) -> String {
        if depth == 0 || rng.below(4) == 0 {
            return if rng.below(2) == 0 { tys[ty].1.to_string() } else { format!("{}", rng.below(9)) };
        }
        match rng.below(5) {
            0 | 1 => {
                let op = ["+", "*", "+", "-"][rng.below(3)]; // no constant `-` chain: rustc denies constant underflow
                format!("({} {} {})", gen(rng, ty, depth - 1, tys), op, gen(rng, ty, depth - 1, tys))
            }
            2 => {
                // cast from another width; the operand must itself be well typed in that width
                let from = rng.below(4);
                format!("(({}) as {})", gen(rng, from, depth - 1, tys), tys[ty].0)
            }
            3 => format!("({} + {})", gen(rng, ty, depth - 1, tys), rng.below(9)),
            _ => format!("({} * {})", rng.below(9), gen(rng, ty, depth - 1, tys)),
        }
    }
    let mut failures = Vec::new();
    for seed in first..first + n {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9));
        let mut src = String::new();
        let mut calls = String::new();
        for k in 0..4 {
            let ty = rng.below(4);
            let body = gen(&mut rng, ty, 3, &tys);
            // A cast of a bare literal-only expression is fine; make sure the body has the return width.
            src.push_str(&format!(
                "fn f{k}(pi: i32, pu: u32, pb: u8, pl: i64) -> {} {{\n    {}\n}}\n\n",
                tys[ty].0, body
            ));
            calls.push_str(&format!("    let r{k} = f{k}(1, 2, 3, 4)\n    println(\"${{r{k}}}\")\n"));
        }
        src.push_str(&format!("fn main() {{\n{calls}}}\n"));
        let dir = work_dir(&format!("mix{seed}"));
        let r = check_source_no_run(&src, &dir);
        let _ = std::fs::remove_dir_all(&dir);
        // rustc denies constant overflow of literal-only arithmetic (`7 * 7 * 7 as u8`): a property of the
        // generated constants, not of width inference.
        if let Err(f) = r.or_else(|f| match &f {
            Failure::Rustc(m) if m.contains("will overflow") => Ok(()),
            _ => Err(f),
        }) {
            failures.push(format!("seed {seed}: {:?}\n{src}", f));
        }
    }
    assert!(failures.is_empty(), "{} failing program(s):\n{}", failures.len(), failures.join("\n---\n"));
}

/// Build with `wj build --no-cargo` and require rustc to accept the result (no execution).
fn check_source_no_run(src: &str, dir: &Path) -> Result<(), Failure> {
    check_source(src, dir, &[], false)
}

#[test]
fn corpus_untyped_accumulator_mixed_with_int_stays_int_in_while_condition() {
    corpus_check("untyped_accumulator_mixed_int");
}
