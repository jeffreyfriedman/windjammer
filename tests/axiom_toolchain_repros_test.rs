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
//! The toolchain repros windjammer-axiom recorded (its `docs/design/toolchain-repros/`, T1-T6), each run through the
//! real `wj` binary: the compiled build must agree with the interpreter and the std declarations.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn wj(dir: &Path, args: &[&str]) -> Output {
    Command::new(WJ).args(args).current_dir(dir).env_remove("WJ_ERROR_FORMAT").output().unwrap()
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

/// `wj run --compiled` of one program; returns its stdout, or panics with the whole output.
fn run_compiled(src: &str) -> String {
    let d = TempDir::new().unwrap();
    fs::write(d.path().join("prog.wj"), src).unwrap();
    let o = wj(d.path(), &["run", "--compiled", "prog.wj"]);
    assert!(o.status.success(), "compiled run failed:\n{}", text(&o));
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn write(root: &Path, rel: &str, body: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

/// T1: `f32::from_bits` / `to_bits` are declared, so a local bound from `f32::from_bits(..)` is an `f32` and a literal
/// compared with it is an `f32` literal (an `f64` only where an `f64` is declared).
#[test]
fn t1_float_from_bits_keeps_its_declared_width() {
    let out = run_compiled(
        "fn main() {\n    let bits = (1.5 as f32).to_bits()\n    let near = f32::from_bits(bits)\n    let wide: f64 = 0.1\n    if near == 1.5 {\n        println(\"${near} ${wide == 0.1} ${f64::from_bits((2.0).to_bits())}\")\n    }\n}\n",
    );
    assert_eq!(out, "1.5 true 2");
}

/// T2: the compiled runtime has what `std/env` and `std/fs` declare: `env::temp_dir()` and `DirEntry.name` / `name()`.
#[test]
fn t2_runtime_has_the_declared_temp_dir_and_dir_entry_name() {
    let out = run_compiled(
        "use std::env\nuse std::fs\n\nfn main() {\n    let dir = env::temp_dir()\n    let mut found = false\n    let mut named = false\n    match fs.read_dir(\".\") {\n        Ok(entries) => {\n            for entry in entries {\n                if entry.name == \"prog.wj\" {\n                    found = true\n                }\n                if entry.name() == \"prog.wj\" {\n                    named = true\n                }\n            }\n        },\n        Err(e) => println(e),\n    }\n    println(\"${dir.len() > 0} ${found} ${named}\")\n}\n",
    );
    assert_eq!(out, "true true true");
}

/// T3: an `int` bound from `call()?` keeps the declared payload width and is cast where it indexes a list.
#[test]
fn t3_int_index_bound_from_try_is_cast_to_usize() {
    let out = run_compiled(
        "struct Group {\n    names: Vec<string>,\n}\n\nfn pick(text: string) -> Result<int, string> {\n    if text == \"b\" {\n        return Ok(1)\n    }\n    Ok(0)\n}\n\nfn lookup(g: Group, text: string) -> Result<string, string> {\n    let idx = pick(text)?\n    Ok(g.names[idx].clone())\n}\n\nfn main() {\n    let g = Group { names: [\"x\", \"y\"] }\n    match lookup(g, \"b\") {\n        Ok(n) => println(n),\n        Err(e) => println(e),\n    }\n}\n",
    );
    assert_eq!(out, "y");
}

/// T4: a library whose one module imports `std::json` derives serde on every type; a module with only an enum and no
/// `use std::json` still gets the import its derives need.
#[test]
fn t4_enum_only_module_gets_the_serde_import() {
    let d = TempDir::new().unwrap();
    let root = d.path();
    write(root, "src/mod.wj", "pub mod stored\npub mod tier\n");
    write(
        root,
        "src/stored.wj",
        "use std::json\n\npub struct Stored {\n    pub key: string,\n}\n\npub fn parse(text: string) -> Result<Stored, string> {\n    json.parse_string::<Stored>(text)\n}\n",
    );
    write(root, "src/tier.wj", "pub enum Tier {\n    Stable,\n    Preview,\n}\n\npub fn stable() -> Tier {\n    Tier::Stable\n}\n");
    let o = wj(root, &["build", "src", "--library", "--module-file", "--check", "-o", "out"]);
    assert!(o.status.success(), "library build failed:\n{}", text(&o));
}

/// T5: a compiled `wj test` of a package with a generated path dependency never points the shared path-deps cache at
/// its temporary runtime copy: a later build of the same package still succeeds.
#[test]
fn t5_compiled_test_does_not_poison_the_path_deps_cache() {
    let d = TempDir::new().unwrap();
    let root = d.path();
    // a name of its own: the path-deps cache is shared by every run on the machine
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let base = format!("t5base_{}_{}", std::process::id(), nanos % 1_000_000_000);
    write(root, &format!("{base}/wj.toml"), &format!("[package]\nname = \"{base}\"\nversion = \"0.1.0\"\nedition = \"2025\"\n\n[lib]\n\n[dependencies]\n"));
    write(root, &format!("{base}/src/mod.wj"), "pub mod sums\npub use sums::total\n");
    write(
        root,
        &format!("{base}/src/sums.wj"),
        "use std::time\n\npub fn total(xs: Vec<int>) -> int {\n    let mut sum = 0\n    for x in xs {\n        sum = sum + x\n    }\n    sum\n}\n\npub fn now_ms() -> int {\n    time.now_millis()\n}\n",
    );
    write(root, "user/wj.toml", &format!("[package]\nname = \"t5user\"\nversion = \"0.1.0\"\nedition = \"2025\"\n\n[lib]\n\n[dependencies]\n{base} = {{ path = \"../{base}\" }}\n"));
    write(root, "user/src/mod.wj", "pub mod doubled\npub use doubled::twice\n");
    write(root, "user/src/doubled.wj", &format!("use {base}::total\n\npub fn twice(xs: Vec<int>) -> int {{\n    total(xs) * 2\n}}\n"));
    write(root, "user/tests/doubled_test.wj", "use crate::twice\n\n@test\nfn test_twice() {\n    assert_eq(twice([1, 2, 3]), 12)\n}\n");
    let user = root.join("user");
    let build = ["build", "src", "--library", "--module-file", "--check", "-o", "out"];
    let o = wj(&user, &build);
    assert!(o.status.success(), "build before test failed:\n{}", text(&o));
    let o = wj(&user, &["test"]);
    assert!(o.status.success(), "compiled test failed:\n{}", text(&o));
    let o = wj(&user, &build);
    assert!(o.status.success(), "build after the compiled test failed (path-deps cache poisoned):\n{}", text(&o));
}

/// T6: `.name()` on a field of a type re-exported through another package is the declared method, never a renamed one.
#[test]
fn t6_name_on_a_reexported_type_is_emitted_as_written() {
    let d = TempDir::new().unwrap();
    let root = d.path();
    let pkg = |name: &str, deps: &str| format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2025\"\n\n[lib]\n\n[dependencies]\n{deps}");
    write(root, "t6_lib/wj.toml", &pkg("t6_lib", ""));
    write(root, "t6_lib/src/mod.wj", "pub mod grant\npub use grant::Deploy\npub use grant::Grant\npub use grant::negotiate\n");
    write(
        root,
        "t6_lib/src/grant.wj",
        "pub enum Deploy {\n    Local,\n    Hosted,\n}\n\nimpl Deploy {\n    pub fn name(self) -> string {\n        match self {\n            Deploy::Local => \"local\",\n            Deploy::Hosted => \"hosted\",\n        }\n    }\n}\n\npub struct Grant {\n    pub deploy: Deploy,\n}\n\npub fn negotiate(hosted: bool) -> Result<Grant, string> {\n    if hosted {\n        Ok(Grant { deploy: Deploy::Hosted })\n    } else {\n        Ok(Grant { deploy: Deploy::Local })\n    }\n}\n",
    );
    write(root, "t6_mid/wj.toml", &pkg("t6_mid", "t6_lib = { path = \"../t6_lib\" }\n"));
    write(root, "t6_mid/src/mod.wj", "pub mod api\npub use api::negotiate_hosted\npub use t6_lib::Grant\npub use t6_lib::Deploy\n");
    write(root, "t6_mid/src/api.wj", "use t6_lib::negotiate\nuse t6_lib::Grant\n\npub fn negotiate_hosted() -> Result<Grant, string> {\n    negotiate(true)\n}\n");
    write(
        root,
        "t6_app/wj.toml",
        "[package]\nname = \"t6_app\"\nversion = \"0.1.0\"\nedition = \"2025\"\n\n[[bin]]\nname = \"t6_app\"\npath = \"src/main.wj\"\n\n[dependencies]\nt6_mid = { path = \"../t6_mid\" }\n",
    );
    write(
        root,
        "t6_app/src/main.wj",
        "use t6_mid::negotiate_hosted\n\nfn main() {\n    match negotiate_hosted() {\n        Ok(grant) => println(\"deploy=${grant.deploy.name()}\"),\n        Err(e) => println(e),\n    }\n}\n",
    );
    let o = wj(&root.join("t6_app"), &["run", "--compiled", "src/main.wj"]);
    assert!(o.status.success(), "compiled run failed:\n{}", text(&o));
    assert!(String::from_utf8_lossy(&o.stdout).contains("deploy=hosted"), "{}", text(&o));
}
