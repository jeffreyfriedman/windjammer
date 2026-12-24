#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "codegen_tests",
))]
//! Generic regression gates, third batch: name collisions between user methods and std/auto-generated
//! ones, slice conversions, literal widths and ownership shapes found compiling a large multi-crate
//! program. Every test emits Rust for a small program and requires `rustc` to accept it.
//!
//! Numeric-width classes belong to the numeric solver (convergence C4) and ownership classes to the
//! convergence stream: those tests are ratcheted in `.config/known-test-failures.txt`.

use std::fs;
use std::process::Command;
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn write_project(files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    for (rel, body) in files {
        let p = dir.path().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, body).unwrap();
    }
    dir
}

fn rustc_accepts(dir: &TempDir, rs: &std::path::Path) -> Result<(), String> {
    let o = Command::new("rustc")
        .args(["--crate-type", "lib", "--edition", "2021", "--emit", "metadata", "-A", "warnings", "-o"])
        .arg(dir.path().join("out.rmeta"))
        .arg(rs)
        .output()
        .unwrap();
    if o.status.success() {
        Ok(())
    } else {
        Err(format!("{}\n--- generated\n{}", String::from_utf8_lossy(&o.stderr), fs::read_to_string(rs).unwrap_or_default()))
    }
}

/// Emit Rust for one program and require rustc to accept it.
fn type_checks(src: &str) {
    let dir = write_project(&[("m.wj", src)]);
    let o = Command::new(WJ).args(["build", "m.wj", "--no-cargo", "--output", "out"]).current_dir(dir.path()).output().unwrap();
    assert!(o.status.success(), "wj build failed:\n{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    if let Err(e) = rustc_accepts(&dir, &dir.path().join("out/m.rs")) {
        panic!("generated Rust does not type-check:\n{e}");
    }
}

/// Library project (`src/mod.wj`) whose generated crate must type-check.
fn project_type_checks(files: &[(&str, &str)]) {
    let dir = write_project(files);
    let o = Command::new(WJ)
        .arg("build")
        .arg(dir.path().join("src/mod.wj"))
        .arg("--output")
        .arg(dir.path().join("gen"))
        .args(["--library", "--no-cargo", "--module-file"])
        .output()
        .unwrap();
    assert!(o.status.success(), "wj build failed:\n{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    if let Err(e) = rustc_accepts(&dir, &dir.path().join("gen/lib.rs")) {
        panic!("generated crate does not type-check:\n{e}");
    }
}

/// A user-defined `to_bytes` on a plain-field struct wins over the auto-generated GPU serializer (no duplicate definition).
#[test]
fn user_to_bytes_method_replaces_the_generated_one() {
    type_checks(r#"pub struct Pair {
    pub lo: u64,
    pub hi: u64,
}

impl Pair {
    pub fn to_bytes(self) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new()
        out.push((self.lo & 255) as u8)
        out
    }
}
"#);
}

/// `name[a..].to_string()` yields an owned `String`, not `&String`, and can be pushed into a `Vec<string>`; a field assigned from an owned parameter stays owned.
#[test]
fn slice_to_string_is_not_borrowed_after_conversion() {
    type_checks(r#"pub struct Store {
    pub items: Vec<Vec<u8>>,
    pub names: Vec<string>,
}

impl Store {
    pub fn set(self, k: usize, data: Vec<u8>) {
        self.items[k] = data
    }

    pub fn tails(self, prefix: string) -> Vec<string> {
        let mut out: Vec<string> = Vec::new()
        let mut i: usize = 0
        while i < self.names.len() {
            let name = self.names[i]
            if name.starts_with(prefix) {
                let rest = name[prefix.len()..].to_string()
                out.push(rest)
            }
            i = i + 1
        }
        out
    }
}
"#);
}

/// A user method named like a std lookup (`contains`) is not given the std key borrow: `self.contains(r.k)` passes the field by value.
#[test]
fn user_method_named_contains_keeps_its_owned_formal() {
    type_checks(r#"pub struct Rec {
    pub k: i64,
}

pub struct Reg {
    pub ids: Vec<i64>,
}

impl Reg {
    pub fn contains(self, id: i64) -> bool {
        let mut i = 0
        while i < self.ids.len() {
            if self.ids[i] == id {
                return true
            }
            i = i + 1
        }
        false
    }

    pub fn has_rec(self, r: Rec) -> bool {
        self.contains(r.k)
    }
}
"#);
}

/// `f64::from_bits(x.to_bits())` resolves (std numeric associated function).
#[test]
fn f64_from_bits_has_a_boundary_signature() {
    type_checks(r#"pub fn roundtrip(x: f64) -> f64 {
    f64::from_bits(x.to_bits())
}
"#);
}

/// Decimal and hex `u64` literals at or above 2^63 lex, and emit as valid `u64` literals.
#[test]
fn u64_literals_above_i64_max_lex_and_emit() {
    type_checks(r#"pub fn a() -> u64 {
    0xff51afd7ed558ccd
}
pub fn b() -> u64 {
    18397679294719823053
}
pub fn c(x: u64) -> u64 {
    x.wrapping_mul(0x9e3779b97f4a7c15)
}
"#);
}

/// `let a = if i < v.len() { v[i] } else { 0 }` with `v: Vec<u64>` types the literal arm `u64` (guard).
#[test]
fn if_else_literal_arm_takes_u64_from_vec_element() {
    type_checks(r#"pub struct Ctr {
    pub cs: Vec<u64>,
}

impl Ctr {
    pub fn merge(self, other: Ctr) -> Ctr {
        let mut merged: Vec<u64> = Vec::new()
        let mut i = 0
        while i < self.cs.len() {
            let a = if i < self.cs.len() {
                self.cs[i]
            } else {
                0
            }
            let b = if i < other.cs.len() {
                other.cs[i]
            } else {
                0
            }
            if a > b {
                merged.push(a)
            } else {
                merged.push(b)
            }
            i = i + 1
        }
        Ctr { cs: merged }
    }
}
"#);
}

/// Nested `vec![vec![..]]` literals take `i64` from the formal, as a binding and as a direct argument (guard).
#[test]
fn nested_vec_literals_follow_i64_formal() {
    type_checks(r#"pub fn total(rows: Vec<Vec<i64>>) -> i64 {
    let mut t: i64 = 0
    for r in rows {
        for v in r {
            t = t + v
        }
    }
    t
}

pub fn run() -> i64 {
    let rows = vec![vec![1, 2], vec![3]]
    total(rows)
}

pub fn run2() -> i64 {
    total(vec![vec![4, 5], vec![6]])
}
"#);
}

/// A struct parameter that is only read through methods defined in another module is borrowed, so the caller can reuse it (guard).
#[test]
fn cross_module_readonly_param_stays_borrowed() {
    project_type_checks(&[
        ("src/store.wj", r#"pub struct Store {
    pub items: Vec<u64>,
    pub last: u64,
}

impl Store {
    pub fn get(self, i: usize) -> u64 {
        self.items[i]
    }
}
"#),
        ("src/store_test.wj", r#"use crate::store::Store

fn check(db: Store, n: usize) {
    assert_eq(db.last, 3)
    let mut i: usize = 0
    while i < n {
        assert_eq(db.get(i), 1)
        i = i + 1
    }
}

pub fn test_twice() {
    let mut db = Store { items: vec![1, 1], last: 3 }
    check(db, 2)
    check(db, 2)
}
"#),
        ("src/mod.wj", r#"pub mod store
pub mod store_test
"#),
    ]);
}

/// A user method named `get` with owned formals, called from another module, is not given the std collection borrow (guard).
#[test]
fn user_get_method_called_across_modules_keeps_owned_formals() {
    project_type_checks(&[
        ("src/mgr.wj", r#"pub struct Mgr {
    pub rows: Vec<Vec<u8>>,
    pub reads: u64,
}

impl Mgr {
    pub fn get(self, t: usize, key: Vec<u8>) -> u64 {
        self.reads = self.reads + 1
        (self.rows[t].len() + key.len()) as u64
    }
}
"#),
        ("src/user.wj", r#"use crate::mgr::Mgr

pub fn read_it(edit m: Mgr, t: usize, key: Vec<u8>) -> u64 {
    m.get(t, key)
}
"#),
        ("src/mod.wj", r#"pub mod mgr
pub mod user
"#),
    ]);
}

/// Numeric solver: `let kind = seed % 5` (u64) then `if kind == 0` with struct-literal branches compares with `0_u64`.
#[test]
fn comparison_of_u64_local_with_literal_inside_struct_if() {
    type_checks(r#"pub struct Case {
    pub seed: u64,
    pub name: string,
}

pub fn case_for(seed: u64) -> Case {
    let kind = seed % 5
    if kind == 0 {
        Case { seed: seed, name: "a" }
    } else {
        Case { seed: seed, name: "b" }
    }
}
"#);
}

/// Numeric solver: `Val::Int(-1)` in an argument whose function returns `Vec<u8>` takes `i64` from the variant field, not `u8` from the unrelated result.
#[test]
fn negative_literal_in_enum_payload_is_typed_by_the_variant() {
    type_checks(r#"pub enum Val {
    Int(i64),
    Flag(bool),
}

pub fn encode(items: Vec<Val>) -> Vec<u8> {
    let mut out = Vec::new()
    for item in items {
        match item {
            Val::Int(n) => out.push((n % 256) as u8),
            Val::Flag(f) => out.push(if f { 1 } else { 0 }),
        }
    }
    out
}

pub fn test_ordering() {
    let neg = encode(vec![Val::Int(-1)])
    let pos = encode(vec![Val::Int(1)])
    assert(neg != pos, "differ")
}
"#);
}

/// Numeric solver: `let n = if a.len() < b.len() { a.len() } else { b.len() }` in a function returning `i32` stays `usize` for `while i < n`.
#[test]
fn len_if_expression_in_i32_function_stays_usize() {
    type_checks(r#"pub fn cmp(a: Vec<u8>, b: Vec<u8>) -> i32 {
    let n = if a.len() < b.len() { a.len() } else { b.len() }
    let mut i: usize = 0
    while i < n {
        if a[i] < b[i] {
            return -1
        }
        i = i + 1
    }
    0
}
"#);
}

/// Numeric solver: `data.len() < 8 + 4 + 16` compares `usize` with `usize`.
#[test]
fn len_compared_with_literal_sum_stays_usize() {
    type_checks(r#"pub fn short(data: Vec<u8>) -> bool {
    if data.len() < 8 + 4 + 16 {
        return true
    }
    false
}
"#);
}

/// Numeric solver: `let mut i = 0` compared with `.len()` in a function that returns the vector keeps `i` and `i + 1` `usize` (the compare must not cast `len()` to `i32`).
#[test]
fn counter_compared_with_len_in_swap_loop_stays_usize() {
    type_checks(r#"pub struct Entry {
    pub id: i64,
    pub score: f64,
}

pub fn sort_desc(entries: Vec<Entry>) -> Vec<Entry> {
    let mut out = entries
    let mut i = 0
    while i < out.len() {
        let mut j = i + 1
        while j < out.len() {
            if out[j].score > out[i].score {
                let tmp = out[i]
                out[i] = out[j]
                out[j] = tmp
            }
            j = j + 1
        }
        i = i + 1
    }
    out
}

pub struct State {
    pub entries: Vec<Entry>,
}

impl State {
    pub fn len(self) -> u32 {
        self.entries.len() as u32
    }
}
"#);
}

/// Ownership (convergence): a `Vec` field passed bare to a function that only borrows its parameter must not make the method take `self` by value.
#[test]
fn field_moved_into_function_keeps_mut_self_callers_valid() {
    type_checks(r#"pub struct E {
    pub key: Vec<u8>,
    pub v: u64,
}

pub fn lb(entries: Vec<E>, key: Vec<u8>) -> usize {
    let mut lo: usize = 0
    while lo < entries.len() {
        if entries[lo].v > 3 {
            break
        }
        lo = lo + 1
    }
    lo + key.len()
}

pub struct M {
    pub mem: Vec<E>,
    pub bytes: usize,
}

impl M {
    pub fn insert(self, entry: E) {
        let at = lb(self.mem, entry.key.clone())
        self.bytes = self.bytes + 1
        if at < self.mem.len() {
            self.mem[at] = entry
        } else {
            self.mem.insert(at, entry)
        }
    }
}

pub fn test_twice() {
    let mut m = M { mem: Vec::new(), bytes: 0 }
    m.insert(E { key: Vec::new(), v: 1 })
    m.insert(E { key: Vec::new(), v: 2 })
}
"#);
}

/// Ownership (convergence): a field passed by value to an `extern fn` must not make the enclosing method
/// take `self` by value, or `&mut self` callers cannot call it.
#[test]
fn field_passed_to_extern_fn_keeps_borrowed_receiver() {
    let dir = write_project(&[(
        "m.wj",
        r#"extern fn store_ffi(path: string, bytes: Vec<u8>) -> bool

pub struct Segment {
    pub bytes: Vec<u8>,
}

pub struct Writer {
    pub path: string,
    pub segment: Segment,
    pub n: u64,
}

impl Writer {
    pub fn flush(self) {
        store_ffi(self.path, self.segment.bytes)
    }

    pub fn append(self, b: u8) -> u64 {
        self.segment.bytes.push(b)
        self.n = self.n + 1
        self.flush()
        self.n
    }
}
"#,
    )]);
    let o = Command::new(WJ).args(["build", "m.wj", "--no-cargo", "--output", "out"]).current_dir(dir.path()).output().unwrap();
    assert!(o.status.success());
    let rs = fs::read_to_string(dir.path().join("out/m.rs")).unwrap();
    assert!(!rs.contains("fn flush(self)"), "flush takes self by value:\n{rs}");
}

/// Borrowed (`&str`) `string` parameters ending the arms of an `if` expression that initializes an owned
/// `String` field are converted in each arm.
#[test]
fn if_arms_of_borrowed_params_into_owned_string_field() {
    type_checks(
        r#"pub struct Check {
    pub code: string,
    pub message: string,
}

fn check(code: string, passed: bool, ok_message: string, bad_message: string) -> Check {
    Check { code: code, message: if passed { ok_message } else { bad_message } }
}

fn main() {
    println(check("c1", true, "fine", "broken").message)
}
"#,
    );
}

/// A list literal in each arm of an `if` expression bound by `let` is a `Vec`, like a list literal assigned
/// directly to a `Vec` field.
#[test]
fn list_literals_in_if_arms_are_vecs() {
    type_checks(
        r#"pub struct Line {
    pub account: string,
    pub cents: int,
}

pub struct Entry {
    pub lines: Vec<Line>,
}

fn line(account: string, cents: int) -> Line {
    Line { account: account, cents: cents }
}

fn build(positive: bool) -> Entry {
    let lines = if positive {
        [line("a", 5), line("b", -5)]
    } else {
        [line("b", 5), line("a", -5)]
    }
    Entry { lines: lines }
}

fn main() {
    println(build(true).lines.len())
}
"#,
    );
}

/// A list literal assigned to a `Vec` field is a `Vec`, like one in a struct-literal initializer.
#[test]
fn list_literal_assigned_to_vec_field_is_a_vec() {
    type_checks(
        r#"pub struct Facts {
    pub accounts: Vec<string>,
    pub count: int,
}

fn main() {
    let mut f = Facts { accounts: [], count: 0 }
    f.accounts = ["1000", "2150"]
    println(f.accounts.len())
}
"#,
    );
}

/// Numeric solver (C4), P0: an untyped `int` accumulator over a field of a struct defined in another module
/// is `i64` (the field type), never narrowed to `i32` (silent truncation of sums).
#[test]
fn untyped_accumulator_over_cross_module_field_is_not_narrowed() {
    let dir = write_project(&[
        (
            "src/model.wj",
            "pub struct Line {\n    pub account: string,\n    pub amount_cents: int,\n}\n\npub struct Draft {\n    pub lines: Vec<Line>,\n}\n",
        ),
        (
            "src/check.wj",
            "use crate::model::Draft\n\npub fn validate(draft: Draft) -> Result<Draft, string> {\n    let mut total = 0\n    for idx in 0..draft.lines.len() {\n        total = total + draft.lines[idx].amount_cents\n    }\n    if total != 0 {\n        return Err(\"must balance\")\n    }\n    Ok(draft)\n}\n",
        ),
        ("src/mod.wj", "pub mod model\npub mod check\n"),
    ]);
    let o = Command::new(WJ)
        .arg("build")
        .arg(dir.path().join("src/mod.wj"))
        .arg("--output")
        .arg(dir.path().join("gen"))
        .args(["--library", "--no-cargo", "--module-file"])
        .output()
        .unwrap();
    assert!(o.status.success(), "wj build failed:\n{}", String::from_utf8_lossy(&o.stderr));
    let rs = fs::read_to_string(dir.path().join("gen/check.rs")).unwrap();
    assert!(!rs.contains("i32"), "the accumulator was narrowed to i32:\n{rs}");
}

/// Numeric solver (C4): untyped integer literals and locals next to an `int` function take `int`, not `i32`.
#[test]
fn untyped_literal_next_to_int_call_is_int() {
    type_checks(
        r#"fn pick(seed: int, n: int) -> int {
    seed % n
}

fn main() {
    let seed = 12345
    let n_lines = 1 + pick(seed, 6)
    let mut total = 0
    let mut i = 0
    while i < n_lines {
        total = total + i
        i = i + 1
    }
    println(total)
}
"#,
    );
}

/// A local variable named like a std module (`fs`) is a value: method calls on it follow its type's
/// signatures, not the module's functions of the same name.
#[test]
fn local_variable_named_like_a_std_module_follows_its_type() {
    type_checks(
        r#"pub struct Disk {
    pub names: Vec<string>,
    pub data: Vec<Vec<u8>>,
}

impl Disk {
    pub fn new() -> Disk {
        Disk { names: Vec::new(), data: Vec::new() }
    }

    pub fn append(self, name: string, bytes: Vec<u8>) -> bool {
        self.names.push(name)
        self.data.push(bytes)
        true
    }
}

pub fn test_append() {
    let mut fs = Disk::new()
    fs.append("k", vec![1, 2, 3])
}
"#,
    );
}

/// Ownership (convergence): reading a `Copy` field of a parameter and passing it to a call
/// (`same(db.last, 3)`, `assert_eq(db.last, 3)`) does not consume the parameter: it is borrowed, so the caller
/// can use it again. (A field read in a comparison, or `db.items.len()`, already keeps the parameter borrowed.)
#[test]
fn copy_field_passed_as_call_argument_keeps_the_parameter_borrowed() {
    let dir = write_project(&[(
        "m.wj",
        r#"pub struct Store {
    pub items: Vec<u64>,
    pub last: u64,
}

fn same(a: u64, b: u64) -> bool {
    a == b
}

fn check(db: Store) -> bool {
    same(db.last, 3)
}

fn main() {
    let db = Store { items: vec![1, 1], last: 3 }
    println(check(db))
    println(check(db))
}
"#,
    )]);
    let o = Command::new(WJ).args(["build", "m.wj", "--no-cargo", "--output", "out"]).current_dir(dir.path()).output().unwrap();
    assert!(o.status.success());
    let rs = fs::read_to_string(dir.path().join("out/m.rs")).unwrap();
    assert!(rs.contains("fn check(db: &Store)"), "a Copy field read made the parameter owned:\n{rs}");
}

// ------------------------------------------------------------------ ecosystem sweep findings

/// Two packages: a call into a dependency whose formal is read-only (`&Vec<String>` in its signature) borrows the
/// argument, even though the dependency was compiled separately.
#[test]
fn call_into_dependency_borrows_a_read_only_vec_formal() {
    let dir = write_project(&[
        ("dep/wj.toml", "[package]\nname = \"origin-rules\"\nversion = \"0.1.0\"\nedition = \"2025\"\n\n[lib]\n"),
        (
            "dep/src/lib.wj",
            "pub fn is_listed(origin: string, allowed: Vec<string>) -> bool {\n    let mut i = 0\n    while i < allowed.len() {\n        let entry = allowed[i]\n        if entry == \"*\" {\n            return true\n        }\n        if entry == origin {\n            return true\n        }\n        i = i + 1\n    }\n    false\n}\n\npub fn allow_origin(origin: string, allowed: Vec<string>) -> Option<string> {\n    if !is_listed(origin, allowed) {\n        return None\n    }\n    let mut j = 0\n    while j < allowed.len() {\n        if allowed[j] == \"*\" {\n            return Some(\"*\")\n        }\n        j = j + 1\n    }\n    Some(origin)\n}\n",
        ),
        (
            "app/wj.toml",
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2025\"\n\n[dependencies]\norigin_rules = { path = \"../dep/build\" }\n\n[lib]\n",
        ),
        (
            "app/src/lib.wj",
            "use origin_rules::allow_origin\n\npub fn cors_allow(origin: string, allowed: Vec<string>) -> Option<string> {\n    allow_origin(origin, allowed)\n}\n",
        ),
    ]);
    let dep = Command::new(WJ).args(["build", "./src", "--library"]).current_dir(dir.path().join("dep")).output().unwrap();
    assert!(dep.status.success(), "dependency build failed:\n{}", String::from_utf8_lossy(&dep.stderr));
    let dep_rs = fs::read_to_string(dir.path().join("dep/build/lib.rs")).unwrap();
    assert!(dep_rs.contains("allowed: &Vec<String>"), "the dependency's formal is not borrowed:\n{dep_rs}");
    let app = Command::new(WJ).args(["build", "./src", "--library", "--no-cargo"]).current_dir(dir.path().join("app")).output().unwrap();
    assert!(app.status.success(), "app build failed:\n{}", String::from_utf8_lossy(&app.stderr));
    let app_rs = fs::read_to_string(dir.path().join("app/build/lib.rs")).unwrap();
    // Either the app keeps an owned formal and borrows at the call, or (IR mode) its formal is
    // borrowed too and the reference passes straight through. An owned Vec into `&Vec` is the bug.
    let owned_then_borrowed = app_rs.contains("allowed: Vec<String>") && app_rs.contains("allow_origin(origin, &allowed)");
    let borrowed_through = app_rs.contains("allowed: &Vec<String>") && app_rs.contains("allow_origin(origin, allowed)");
    assert!(owned_then_borrowed || borrowed_through, "owned Vec passed to a borrowed formal:\n{app_rs}");
}

/// The `int` argument of the blocking sleep reaches the runtime (compiled, then run).
#[test]
fn blocking_sleep_accepts_an_int_argument() {
    let dir = write_project(&[(
        "m.wj",
        "use std::async::sleep_ms_blocking\n\npub fn pause_ms(ms: int) {\n    if ms <= 0 {\n        return\n    }\n    sleep_ms_blocking(ms)\n}\n\nfn main() {\n    pause_ms(1)\n    pause_ms(0 - 5)\n    println(\"ok\")\n}\n",
    )]);
    let o = Command::new(WJ).args(["run", "--compiled", "m.wj"]).current_dir(dir.path()).output().unwrap();
    assert!(o.status.success(), "compiled run failed:\n{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    assert!(String::from_utf8_lossy(&o.stdout).trim_end().ends_with("ok"));
}

/// Numeric solver (C4): `out.push(i + 1)` where `i` is bounded by `lines.len()` and `out` is returned as
/// `Vec<int>` keeps the index arithmetic `int`.
#[test]
fn usize_index_pushed_into_int_vec_is_converted() {
    type_checks(
        r#"pub fn matching_lines(lines: Vec<string>, needle: string) -> Vec<int> {
    let mut out = Vec::new()
    let mut i = 0
    while i < lines.len() {
        if lines[i] == needle {
            out.push(i + 1)
        }
        i = i + 1
    }
    out
}
"#,
    );
}

/// An `Option` field of an owned parameter matched inside a loop is borrowed, so the payload is not moved on
/// the first iteration.
#[test]
fn option_field_matched_inside_loops_is_borrowed() {
    project_type_checks(&[
        (
            "src/search.wj",
            r#"pub struct Opts {
    pub invert: bool,
}

pub struct Command {
    pub paths: Vec<string>,
    pub options: Opts,
    pub replace: Option<string>,
}

fn lines_of(path: string, cmd: Command) -> Result<Vec<string>, string> {
    let mut out = Vec::new()
    out.push(path)
    Ok(out)
}

fn score(invert: bool, opts: Opts) -> Result<Vec<int>, string> {
    let mut out = Vec::new()
    out.push(1)
    Ok(out)
}

pub fn run(cmd: Command) -> Result<(string, int), string> {
    let mut total = 0
    for root in cmd.paths {
        let files = match lines_of(root, cmd) {
            Ok(list) => list,
            Err(e) => return Err(e),
        }
        for path in files {
            match cmd.replace {
                Some(replacement) => {
                    total = total + replacement.len() + path.len()
                },
                None => {
                    let hits = match score(false, cmd.options) {
                        Ok(h) => h,
                        Err(e) => return Err(e),
                    }
                    total = total + hits.len()
                },
            }
        }
    }
    Ok(("", total))
}
"#,
        ),
        ("src/mod.wj", "pub mod search\n"),
    ]);
}

/// String-literal arms of a `match` bound by an unannotated `let` are owned `String`s (the binding is ascribed
/// `String`), also when the function does not return a string.
#[test]
fn match_string_literal_arms_into_unannotated_let_are_owned() {
    type_checks(
        r#"pub enum Level {
    Low,
    High,
}

fn pick() -> Level {
    Level::High
}

fn main() {
    let e = pick()
    let m = match e {
        Level::Low => "Low",
        Level::High => "High",
    }
    println("level ${m}")
}
"#,
    );
}
