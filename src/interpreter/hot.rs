//! Hot reload of function bodies for long-running programs (`wj run --hot`, ADR-0024 spike).
//!
//! A watcher thread polls the program's files; the interpreter applies changes at a safe point (function
//! entry), so no running frame is touched: frames already executing keep the body they started with.
//! A changed function or method whose signature is unchanged gets its new body; anything else (a new or
//! removed item, a changed signature, a struct/enum/trait change) is reported as needing a restart and the
//! old code keeps running. Values, globals and heap state are untouched, so program state survives.

use super::engine::Interpreter;
use crate::parser::{FunctionDecl, Item};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

pub struct HotState {
    pending: Arc<AtomicBool>,
    changed: Arc<Mutex<Vec<PathBuf>>>,
    /// Item shapes (signatures, type layouts; no bodies) per file, as last loaded.
    shapes: HashMap<PathBuf, Vec<String>>,
}

fn mtime(p: &PathBuf) -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(p).ok()?;
    Some((m.modified().ok()?, m.len()))
}

/// What the watcher saw of a file: its modification time and length.
type Stamp = Option<(SystemTime, u64)>;

/// Reports a change of a file only once the file has stopped changing: a stamp that differs from the last reported
/// one is reported when two polls in a row return it. An editor or `fs::write` truncates the file and then writes
/// it, so a poll can land between the two steps (empty or partial text, and the next stamp follows within
/// microseconds); reporting that stamp made the safe point read the half-written file (a Linux-only flake of
/// `hot_reload_swaps_a_body_and_keeps_state`). The cost is one poll interval of latency.
struct Settle {
    reported: Stamp,
    seen: Stamp,
}

impl Settle {
    fn new(now: Stamp) -> Self {
        Settle { reported: now, seen: now }
    }

    /// One poll: `true` when the file has a new stamp that held for two polls.
    fn poll(&mut self, now: Stamp) -> bool {
        let steady = now == self.seen;
        self.seen = now;
        if steady && now != self.reported {
            self.reported = now;
            return true;
        }
        false
    }
}

/// Text that must stay equal for a body swap to be safe: parameters (names, types, ownership) and return type.
fn sig(name: &str, params: &[crate::parser::Parameter<'_>], ret: Option<&crate::parser::Type>, is_async: bool) -> String {
    let ps: Vec<String> = params.iter().map(|p| format!("{}:{:?}:{:?}", p.name, p.type_, p.ownership)).collect();
    format!("{}({})->{:?} async={}", name, ps.join(","), ret, is_async)
}

fn signature(d: &FunctionDecl<'_>) -> String {
    sig(&d.name, &d.parameters, d.return_type.as_ref(), d.is_async)
}

fn def_signature(f: &super::engine::FuncDef) -> String {
    sig(&f.name, f.params, f.ret, f.is_async)
}

/// Shape of non-function items (a change here needs a restart).
fn shape(items: &[Item<'_>]) -> Vec<String> {
    let mut v = Vec::new();
    for it in items {
        match it {
            Item::Function { decl, .. } => v.push(format!("fn {}", signature(decl))),
            Item::Impl { block, .. } => {
                for f in &block.functions {
                    v.push(format!("impl {} {:?} fn {}", block.type_name, block.trait_name, signature(f)));
                }
            }
            Item::Struct { decl, .. } => v.push(format!("struct {} {:?}", decl.name, decl.fields.iter().map(|f| (&f.name, &f.field_type)).collect::<Vec<_>>())),
            Item::Enum { decl, .. } => v.push(format!("enum {} {}", decl.name, decl.variants.len())),
            other => v.push(format!("{:?}", std::mem::discriminant(other))),
        }
    }
    v.sort();
    v
}

impl Interpreter {
    /// Start watching the loaded program's files (call after loading, before `call_main`).
    pub fn enable_hot_reload(&mut self) {
        let mut files: Vec<PathBuf> = self.modules.iter().map(|m| m.file.clone()).filter(|f| f.is_file()).collect();
        files.sort();
        files.dedup();
        // The baseline is taken here, not in the watcher thread: the thread may first run long after this returns,
        // and an edit made in between would become its baseline and never be seen. Taken before the sources are
        // read for `shapes`, so an edit during that read is reported too.
        let mut watch = Watch::new(files);
        let shapes = watch
            .files
            .iter()
            .filter_map(|f| {
                let src = std::fs::read_to_string(f).ok()?;
                let p = super::loader::parse_source(&src, &f.to_string_lossy()).ok()?;
                Some((f.clone(), shape(&p.items)))
            })
            .collect();
        let pending = Arc::new(AtomicBool::new(false));
        let changed = Arc::new(Mutex::new(Vec::new()));
        let (p, c) = (pending.clone(), changed.clone());
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(Duration::from_millis(20));
                for f in watch.poll() {
                    c.lock().unwrap().push(f);
                    p.store(true, Ordering::Release);
                }
            }
        });
        self.hot = Some(Box::new(HotState { pending, changed, shapes }));
    }

    /// Safe point (function entry): apply pending edits.
    #[inline]
    pub(crate) fn hot_safe_point(&mut self) {
        let Some(h) = &self.hot else { return };
        if !h.pending.swap(false, Ordering::Acquire) {
            return;
        }
        let files: Vec<PathBuf> = std::mem::take(&mut *h.changed.lock().unwrap());
        for f in files {
            self.reload_file(&f);
        }
    }

    fn reload_file(&mut self, file: &PathBuf) {
        let Some(m) = self.modules.iter().position(|x| &x.file == file) else { return };
        let Ok(src) = std::fs::read_to_string(file) else { return };
        let Ok(program) = super::loader::parse_source(&src, &file.to_string_lossy()) else {
            eprintln!("[wj hot] {}: parse error; keeping the running code", file.display());
            return;
        };
        let program = self.retain_program(program);
        let new_shape = shape(&program.items);
        let restart = self.hot.as_mut().map(|h| h.shapes.insert(file.clone(), new_shape.clone()) != Some(new_shape)).unwrap_or(false);
        let mut swapped = 0;
        for it in &program.items {
            match it {
                Item::Function { decl, .. } => {
                    if let Some(f) = self.modules[m].funcs.get(&decl.name) {
                        if def_signature(f) == signature(decl) {
                            let nf = self.func_from_decl(decl, m, None, &[]);
                            self.modules[m].funcs.insert(decl.name.clone(), nf);
                            swapped += 1;
                        }
                    }
                }
                Item::Impl { block, .. } => {
                    let ty = self.type_key(m, &super::register::base_type_name(&block.type_name)).to_string();
                    for func in &block.functions {
                        let key = match &block.trait_name {
                            Some(tr) => (ty.clone(), format!("{}::{}", self.trait_key(m, tr), func.name)),
                            None => (ty.clone(), func.name.clone()),
                        };
                        if self.methods.get(&key).is_some_and(|f| def_signature(f) == signature(func)) {
                            let nf = self.func_from_decl(func, m, Some(&ty), &block.type_params);
                            self.methods.insert(key, nf.clone());
                            if block.trait_name.is_some() {
                                self.methods.insert((ty.clone(), func.name.clone()), nf);
                            }
                            swapped += 1;
                        }
                    }
                }
                _ => {}
            }
        }
        if restart {
            eprintln!("[wj hot] {}: signatures or types changed; bodies swapped where shapes match, restart (`wj run --watch`) to apply the rest", file.display());
        }
        eprintln!("[wj hot] reloaded {} function(s) from {}", swapped, file.display());
    }
}

/// The watcher thread's state, one poll at a time (the thread calls `poll` every 20 ms; the tests call it by hand).
struct Watch {
    files: Vec<PathBuf>,
    settle: Vec<Settle>,
}

impl Watch {
    fn new(files: Vec<PathBuf>) -> Self {
        let settle = files.iter().map(|f| Settle::new(mtime(f))).collect();
        Watch { files, settle }
    }

    /// The files whose change has settled since the last poll.
    fn poll(&mut self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for (f, s) in self.files.iter().zip(self.settle.iter_mut()) {
            if s.poll(mtime(f)) {
                out.push(f.clone());
            }
        }
        out
    }
}

#[cfg(test)]
mod settle_tests {
    use super::{Settle, Stamp};
    use std::time::{Duration, SystemTime};

    fn at(ms: u64, len: u64) -> Stamp {
        Some((SystemTime::UNIX_EPOCH + Duration::from_millis(ms), len))
    }

    #[test]
    fn an_untouched_file_is_never_reported() {
        let mut s = Settle::new(at(1, 10));
        assert!(!s.poll(at(1, 10)) && !s.poll(at(1, 10)));
    }

    #[test]
    fn a_truncated_then_written_file_is_reported_once_with_its_final_stamp() {
        let mut s = Settle::new(at(1, 10));
        assert!(!s.poll(at(2, 0)), "the truncated file is a transient stamp, not yet reported");
        assert!(!s.poll(at(3, 40)), "the written file is new again: wait for it to hold");
        assert!(s.poll(at(3, 40)), "held for two polls: reported");
        assert!(!s.poll(at(3, 40)), "and only once");
    }

    #[test]
    fn a_change_that_holds_is_reported_after_one_more_poll() {
        let mut s = Settle::new(at(1, 10));
        assert!(!s.poll(at(2, 12)));
        assert!(s.poll(at(2, 12)));
    }

    #[test]
    fn a_file_restored_to_the_reported_stamp_is_not_a_change() {
        let mut s = Settle::new(at(1, 10));
        assert!(!s.poll(at(2, 0)));
        assert!(!s.poll(at(1, 10)) && !s.poll(at(1, 10)));
    }

    /// The editor's way of saving, polled by hand: the file is truncated, a poll lands, then the text is written.
    /// Nothing is reported for the empty file; the written file is reported exactly once, after it held for a poll.
    #[test]
    fn a_save_that_truncates_first_reports_one_change_and_never_the_empty_file() {
        use super::Watch;
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("step.wj");
        std::fs::write(&f, "pub fn step(n: int) -> int {\n    n + 1\n}\n").unwrap();
        let mut w = Watch::new(vec![f.clone()]);
        assert!(w.poll().is_empty(), "nothing changed yet");
        std::fs::write(&f, "").unwrap();
        assert!(w.poll().is_empty(), "the truncated file is not reported");
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "", "the poll saw the empty file");
        std::fs::write(&f, "pub fn step(n: int) -> int {\n    n + 1000\n}\n").unwrap();
        assert!(w.poll().is_empty(), "the new text is seen once: not yet reported");
        assert_eq!(w.poll(), vec![f.clone()], "it held for a second poll: reported, with the text complete");
        assert!(std::fs::read_to_string(&f).unwrap().contains("n + 1000"));
        assert!(w.poll().is_empty(), "and only once");
    }
}

#[cfg(test)]
mod tests {
    //! Hot reload swaps a body that holds closures and islands: the swapped-in body is compiled from ITS OWN text, so the
    //! names its closures capture are the new body's, never a name set scanned from the body it replaced (the scans of
    //! `resolved::island::ast_text` users: `closure::create`/`compile`, `Island::new`/`with_copies`). No sleeps: the swap
    //! tests call the reload entry points themselves, which is what the watcher's thread ends up calling; only the lost-edit
    //! test starts the watcher.
    use super::*;
    use crate::interpreter::engine::Interpreter;
    use crate::interpreter::value::Value;

    const V1: &str = "fn compute(n: int) -> int {\n    let base = 10\n    let add = |x| x + base\n    add(n)\n}\n\nfn tally(n: int) -> int {\n    let mut total = 0\n    let k = 5\n    for i in 0..n {\n        total += i + k\n    }\n    total\n}\n\nfn main() {\n    println(\"${compute(1)} ${tally(3)}\")\n}\n";
    // `compute` captures other names (two, one of them used twice); `tally` names other locals
    const V2: &str = "fn compute(n: int) -> int {\n    let scale = 7\n    let bias = 3\n    let f = |x| x * scale + bias\n    f(n) + f(1)\n}\n\nfn tally(n: int) -> int {\n    let mut total = 0\n    let step = 2\n    for i in 0..n {\n        total += i * step\n    }\n    total\n}\n\nfn main() {\n    println(\"${compute(1)} ${tally(3)}\")\n}\n";
    // `compute` captures a third name, and the first one again with another meaning
    const V3: &str = "fn compute(n: int) -> int {\n    let offset = 100\n    let base = 1000\n    let g = |x| x - offset + base\n    g(n)\n}\n\nfn tally(n: int) -> int {\n    let mut total = 0\n    let k = 50\n    for i in 0..n {\n        total += i + k\n    }\n    total\n}\n\nfn main() {\n    println(\"${compute(1)} ${tally(3)}\")\n}\n";

    fn int(v: Result<Value, crate::interpreter::error::Ctl>) -> i128 {
        match v {
            Ok(Value::Int(i, _)) => i,
            Ok(other) => panic!("not an int: {other:?}"),
            Err(_) => panic!("the call failed"),
        }
    }

    /// `compute(5)` and `tally(4)` as the interpreter sees the functions NOW (looked up again: a swap replaces the `FuncDef`).
    fn run(it: &mut Interpreter) -> (i128, i128) {
        let mut one = |name: &str, n: i128| {
            let f = it.modules[0].funcs.get(name).cloned().expect("function");
            int(it.call_func(&f, vec![Value::Int(n, crate::interpreter::int::IntTy::I64)], None))
        };
        (one("compute", 5), one("tally", 4))
    }

    fn loaded(dir: &std::path::Path, engine_resolved: bool) -> (Interpreter, PathBuf) {
        let file = dir.join("main.wj");
        std::fs::write(&file, V1).unwrap();
        let mut it = Interpreter::new_capturing();
        it.set_engine_resolved(engine_resolved);
        it.load_program_at(&file).expect("load");
        let file = it.modules[0].file.clone();
        (it, file)
    }

    // what the three bodies compute, worked out by hand: compute(5), tally(4)
    const OLD: (i128, i128) = (15, 26); // 5 + 10; the sum of i + 5 for i in 0..4
    const NEW: (i128, i128) = (48, 12); // f(5) + f(1) = 38 + 10; the sum of i * 2
    const NEWER: (i128, i128) = (905, 206); // 5 - 100 + 1000; the sum of i + 50

    fn in_a_big_stack(f: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new().stack_size(256 << 20).spawn(f).unwrap().join().unwrap();
    }

    /// The compiled engine (closure `create` scans the body for the names it captures, islands scan for the names they copy):
    /// each swap is followed by a call that must use the new body's names. The reload is `reload_file`, the watcher's.
    #[test]
    fn a_swapped_body_captures_the_names_of_the_new_text() {
        in_a_big_stack(|| {
            let dir = tempfile::tempdir().unwrap();
            let (mut it, file) = loaded(dir.path(), true);
            assert_eq!(run(&mut it), OLD);
            assert_eq!(run(&mut it), OLD, "a second call of the compiled body");
            for (src, want) in [(V2, NEW), (V3, NEWER), (V1, OLD), (V2, NEW)] {
                std::fs::write(&file, src).unwrap();
                it.reload_file(&file);
                assert_eq!(run(&mut it), want);
                assert_eq!(run(&mut it), want, "a second call of the swapped body");
            }
        });
    }

    /// The same through the safe point the running program reaches (`hot_safe_point` at the next call, with the watcher's
    /// flag raised by hand): the call that finds the edit still runs the body it resolved, the next one runs the new one.
    #[test]
    fn the_safe_point_applies_the_edit_between_calls() {
        in_a_big_stack(|| {
            let dir = tempfile::tempdir().unwrap();
            let (mut it, file) = loaded(dir.path(), true);
            it.hot = Some(Box::new(HotState { pending: Arc::new(AtomicBool::new(false)), changed: Arc::new(Mutex::new(Vec::new())), shapes: HashMap::new() }));
            assert_eq!(run(&mut it), OLD);
            std::fs::write(&file, V2).unwrap();
            let h = it.hot.as_ref().unwrap();
            h.changed.lock().unwrap().push(file.clone());
            h.pending.store(true, Ordering::Release);
            let first = run(&mut it);
            // `compute` resolved its body, then the safe point of its own call swapped the module's table: that call is old; `tally`'s is new
            assert_eq!(first, (OLD.0, NEW.1), "the call that meets the edit keeps the body it resolved");
            assert_eq!(run(&mut it), NEW);
        });
    }

    /// An edit made as soon as `enable_hot_reload` returns is seen, even if the watcher thread has not run yet.
    /// The wait is for the watcher's own flag; the poll bound only turns a lost edit into a failure instead of a hang.
    #[test]
    fn an_edit_right_after_enabling_is_not_lost() {
        in_a_big_stack(|| {
            for round in 0..20 {
                let dir = tempfile::tempdir().unwrap();
                let (mut it, file) = loaded(dir.path(), true);
                it.enable_hot_reload();
                std::fs::write(&file, V2).unwrap();
                // A bounded poll count (about 60 s of 1 ms sleeps) instead of a clock deadline keeps this file free of clock reads.
                let mut polls = 0u32;
                while !it.hot.as_ref().unwrap().pending.load(Ordering::Acquire) {
                    polls += 1;
                    assert!(polls < 60_000, "round {round}: the edit was never seen");
                    std::thread::sleep(Duration::from_millis(1));
                }
                it.hot_safe_point();
                assert_eq!(run(&mut it), NEW);
            }
        });
    }

    /// Two modules each declare `P` with a method of the same signature: an edit of `b.wj` swaps the method of `b`'s `P`, and
    /// leaves the other `P` (declared in the root, and in `a`) as it was.
    #[test]
    fn a_swap_changes_the_method_of_the_edited_modules_own_type() {
        in_a_big_stack(|| {
            let dir = tempfile::tempdir().unwrap();
            let module = |k: &str| format!("pub struct P {{\n    pub x: int,\n}}\n\nimpl P {{\n    pub fn get(self) -> int {{\n        self.x + {k}\n    }}\n}}\n\npub fn of(n: int) -> int {{\n    let p = P {{ x: n }}\n    p.get()\n}}\n");
            let main = format!("use a\nuse b\n\n{}\nfn all(n: int) -> int {{\n    of(n) * 1000000 + a::of(n) * 1000 + b::of(n)\n}}\n\nfn main() {{\n    println(\"${{all(1)}}\")\n}}\n", module("1"));
            for (f, text) in [("main.wj", main), ("a.wj", module("2")), ("b.wj", module("3"))] {
                std::fs::write(dir.path().join(f), text).unwrap();
            }
            let mut it = Interpreter::new_capturing();
            it.load_program_at(&dir.path().join("main.wj")).expect("load");
            let all = |it: &mut Interpreter| {
                let f = it.modules[0].funcs.get("all").cloned().expect("function");
                int(it.call_func(&f, vec![Value::Int(1, crate::interpreter::int::IntTy::I64)], None))
            };
            assert_eq!(all(&mut it), 2_003_004);
            let b = it.modules.iter().map(|m| m.file.clone()).find(|f| f.ends_with("b.wj")).expect("module b");
            std::fs::write(&b, module("50")).unwrap();
            it.reload_file(&b);
            assert_eq!(all(&mut it), 2_003_051);
        });
    }
}
