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

/// How long after a file's mtime a matching (mtime, length) stops proving the file unchanged: an edit inside the same
/// timestamp tick keeps both. Git's "racy clean" rule, with a tick wide enough for coarse filesystems.
const TICK: Duration = Duration::from_secs(2);

/// What a file looked like when its text was read: stat taken BEFORE the read, hash of the text actually read.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Stamp {
    mtime: SystemTime,
    len: u64,
    hash: u64,
}

fn hash_of(text: &[u8]) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    h.write(text);
    h.finish()
}

impl Stamp {
    fn of(p: &PathBuf) -> Option<(Stamp, String)> {
        let m = std::fs::metadata(p).ok()?;
        let text = std::fs::read_to_string(p).ok()?;
        Some((
            Stamp {
                mtime: m.modified().ok()?,
                len: m.len(),
                hash: hash_of(text.as_bytes()),
            },
            text,
        ))
    }

    /// An equal (mtime, length) may hide an edit made in the same tick as the stamp: until `now` is a tick past the mtime,
    /// only the content settles it. An mtime in the future (clock skew) stays racy.
    fn racy(&self, now: SystemTime) -> bool {
        self.mtime.checked_add(TICK).map_or(true, |end| now < end)
    }
}

/// Did the file change since `base`? `meta` is its stat now, `content_hash` reads and hashes it (only called when the stat
/// cannot settle it). Deterministic: the clock and the file are arguments.
fn changed_since(
    base: &Option<Stamp>,
    meta: Option<(SystemTime, u64)>,
    now: SystemTime,
    content_hash: impl FnOnce() -> Option<u64>,
) -> bool {
    match (base, meta) {
        (None, None) => false,
        (Some(b), Some((t, len))) if b.mtime == t && b.len == len => {
            b.racy(now) && content_hash().is_some_and(|h| h != b.hash)
        }
        _ => true,
    }
}

fn meta_of(p: &PathBuf) -> Option<(SystemTime, u64)> {
    let m = std::fs::metadata(p).ok()?;
    Some((m.modified().ok()?, m.len()))
}

thread_local! {
    /// Stamps and text of the sources read while loading, when the run asked for hot reload (`record_loads`).
    static LOADED: std::cell::RefCell<Option<HashMap<PathBuf, (Stamp, String)>>> = const { std::cell::RefCell::new(None) };
}

/// Start (or stop) recording each source's stamp as the loader reads it, so `enable_hot_reload` can baseline against what
/// was LOADED, not against what is on disk by the time it runs.
pub(crate) fn record_loads(on: bool) {
    LOADED.with(|l| *l.borrow_mut() = on.then(HashMap::new));
}

/// `std::fs::read_to_string` for a program source: the stat comes first, the hash is of the text returned.
pub(crate) fn read_source(p: &std::path::Path) -> std::io::Result<String> {
    let pre = LOADED
        .with(|l| l.borrow().is_some())
        .then(|| {
            std::fs::metadata(p)
                .ok()
                .and_then(|m| Some((m.modified().ok()?, m.len())))
        })
        .flatten();
    let text = std::fs::read_to_string(p)?;
    if let Some((mtime, len)) = pre {
        let stamp = Stamp {
            mtime,
            len,
            hash: hash_of(text.as_bytes()),
        };
        LOADED.with(|l| {
            l.borrow_mut()
                .as_mut()
                .map(|m| m.insert(p.to_path_buf(), (stamp, text.clone())))
        });
    }
    Ok(text)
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
        // (`record_loads`: what the loader read, stamped before it read it.)
        let loaded = LOADED.with(|l| l.borrow_mut().take()).unwrap_or_default();
        let mut last: Vec<Option<Stamp>> = files
            .iter()
            .map(|f| {
                loaded
                    .get(f)
                    .map(|(s, _)| *s)
                    .or_else(|| Stamp::of(f).map(|(s, _)| s))
            })
            .collect();
        let shapes = files
            .iter()
            .filter_map(|f| {
                // The text the loader kept, not the file as it is now: an edit made since the load must still be
                // reported (as a changed shape) when the watcher sees it.
                let src = match loaded.get(f) {
                    Some((_, text)) => text.clone(),
                    None => std::fs::read_to_string(f).ok()?,
                };
                let p = super::loader::parse_source(&src, &f.to_string_lossy()).ok()?;
                Some((f.clone(), shape(&p.items)))
            })
            .collect();
        let pending = Arc::new(AtomicBool::new(false));
        let changed = Arc::new(Mutex::new(Vec::new()));
        let (p, c) = (pending.clone(), changed.clone());
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(20));
            for (i, f) in files.iter().enumerate() {
                if changed_since(&last[i], meta_of(f), SystemTime::now(), || {
                    Stamp::of(f).map(|(s, _)| s.hash)
                }) {
                    last[i] = Stamp::of(f).map(|(s, _)| s);
                    c.lock().unwrap().push(f.clone());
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

    /// An edit made after the loader read the sources but before `enable_hot_reload` ran is seen: the baseline is the stamp
    /// taken as the file was read, not the file as it is when hot reload starts. (Without `record_loads` the edited file
    /// becomes the baseline and the edit is never reported: this goes red.) Bounded poll, as above.
    #[test]
    fn an_edit_between_load_and_enable_is_seen() {
        in_a_big_stack(|| {
            let dir = tempfile::tempdir().unwrap();
            record_loads(true);
            let (mut it, file) = loaded(dir.path(), true);
            std::fs::write(&file, V2).unwrap();
            it.enable_hot_reload();
            record_loads(false);
            let mut polls = 0u32;
            while !it.hot.as_ref().unwrap().pending.load(Ordering::Acquire) {
                polls += 1;
                assert!(
                    polls < 60_000,
                    "the edit made between load and enable was never seen"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            it.hot_safe_point();
            assert_eq!(run(&mut it), NEW);
        });
    }

    /// The shapes are those of the program the loader kept, not of the file when hot reload starts: a type added between
    /// load and enable is a shape change the reload reports (a restart is needed), so the baseline must not contain it.
    /// (Reading the shapes from disk makes the two equal and this goes red.)
    #[test]
    fn the_shape_baseline_is_the_loaded_program_not_the_file_now() {
        in_a_big_stack(|| {
            let dir = tempfile::tempdir().unwrap();
            record_loads(true);
            let (mut it, file) = loaded(dir.path(), true);
            let edited = format!("{V1}\nstruct AddedAfterLoad {{\n    x: int,\n}}\n");
            std::fs::write(&file, &edited).unwrap();
            it.enable_hot_reload();
            record_loads(false);
            let shape_of = |src: &str| {
                let p = super::super::loader::parse_source(src, "main.wj").unwrap();
                shape(&p.items)
            };
            let base = it.hot.as_ref().unwrap().shapes.get(&file).cloned();
            assert_eq!(base, Some(shape_of(V1)), "the baseline is the loaded text");
            assert_ne!(shape_of(V1), shape_of(&edited), "the edit changes the shape");
        });
    }

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    fn stamp(secs: u64, len: u64, hash: u64) -> Option<Stamp> {
        Some(Stamp {
            mtime: at(secs),
            len,
            hash,
        })
    }

    /// Git's racy-clean rule on explicit clocks: equal (mtime, length) proves nothing until the clock is a tick past the
    /// mtime, so the content decides; after that the stat alone does, and the file is not read.
    #[test]
    fn an_equal_stat_inside_the_tick_defers_to_the_content() {
        let base = stamp(1000, 40, 7);
        let same = Some((at(1000), 40));
        let unread = || -> Option<u64> { panic!("the content must not be read") };
        assert!(
            changed_since(&base, same, at(1001), || Some(8)),
            "same stat, same tick, other content: changed"
        );
        assert!(
            !changed_since(&base, same, at(1001), || Some(7)),
            "same stat, same tick, same content: unchanged"
        );
        assert!(
            !changed_since(&base, same, at(1002), unread),
            "a tick past the mtime, the stat is trusted"
        );
        assert!(
            changed_since(&base, same, at(999), || Some(8)),
            "an mtime in the future stays racy"
        );
        assert!(
            changed_since(&base, Some((at(1001), 40)), at(5000), unread),
            "another mtime is a change"
        );
        assert!(
            changed_since(&base, Some((at(1000), 41)), at(5000), unread),
            "another length is a change"
        );
        assert!(
            changed_since(&base, None, at(5000), unread),
            "a removed file is a change"
        );
        assert!(!changed_since(&None, None, at(5000), unread));
    }

    /// The same on real files with the mtime set by hand (no sleeping): a same-length rewrite that keeps the mtime.
    #[test]
    fn a_same_length_edit_in_one_tick_is_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a.wj");
        let set = |text: &str| {
            std::fs::write(&f, text).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&f)
                .unwrap()
                .set_modified(at(1000))
                .unwrap();
        };
        set("fn a() -> int { 1 }\n");
        let (base, _) = Stamp::of(&f).unwrap();
        set("fn a() -> int { 2 }\n");
        assert_eq!(
            meta_of(&f),
            Some((base.mtime, base.len)),
            "the stat cannot tell the two apart"
        );
        let hash = || Stamp::of(&f).map(|(s, _)| s.hash);
        assert!(changed_since(&Some(base), meta_of(&f), at(1000), hash));
        assert!(!changed_since(&Some(base), meta_of(&f), at(1000), || Some(
            base.hash
        )));
    }
}
