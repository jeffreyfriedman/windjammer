//! ADR-0031, "Test-only surfaces": a Rust crate under `[dev-dependencies]` with a signature surface is served to
//! `wj test` (interpreted and compiled) and to nothing else.
//! Run: `cargo test --release --test all dev_dependency_surfaces_test::`.
//!
//! Fixture: `probe` (`[dependencies]`) declares an opaque `Device`; `probe_testing` (`[dev-dependencies]`) returns
//! one through the named import `use probe::{Device}` in its surface. `probe::assertions()` is a
//! `#[cfg(debug_assertions)]` item, so its answer says which Cargo profile built the code that ran. The oracles
//! are the crates themselves and the files the hosts are built from, in a private cache root
//! (`WJ_CARGO_TARGET_ROOT`). `scripts/verify-wj-gpu-s1-mutations.sh` replays the must-fail mutants against
//! these tests.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

const PROBE_LIB: &str = r#"
pub struct Device { label: String }
impl Device {
    pub fn label(&self) -> String { self.label.clone() }
}
pub fn open(label: &str) -> Device { Device { label: label.to_string() } }
#[cfg(debug_assertions)]
pub fn assertions() -> String { "on".to_string() }
#[cfg(not(debug_assertions))]
pub fn assertions() -> String { "off".to_string() }
"#;

const PROBE_TESTING_LIB: &str = r#"
pub fn open_fake(label: &str) -> probe::Device { probe::open(&format!("fake:{label}")) }
"#;

const PROBE_SURFACE: &str = "\
pub struct Device {}

impl Device {
    pub fn label(&self) -> string
}

pub fn open(label: string) -> Device
pub fn assertions() -> string
";

const PROBE_TESTING_SURFACE: &str = "\
use probe::{Device}

pub fn open_fake(label: string) -> Device
";

const FAKE_TEST: &str = "\
use probe
use probe_testing

@test
fn test_fake_device_reaches_probe() {
    let d = probe_testing::open_fake(\"unit\")
    assert_eq(d.label(), \"fake:unit\")
}

@test
fn test_host_has_debug_assertions() {
    assert_eq(probe::assertions(), \"on\")
}
";

/// A program that names only the `[dependencies]` crate.
const RUN_MAIN: &str = "\
use probe

fn main() {
    let d = probe::open(\"main\")
    println(\"${d.label()} ${probe::assertions()}\")
}
";

/// A program that calls the dev-dependency: refused for every run and build entry.
const DEV_MAIN: &str = "\
use probe_testing

fn main() {
    let d = probe_testing::open_fake(\"main\")
    println(d.label())
}
";

struct Project {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    cache: PathBuf,
}

fn text(o: &Output) -> String {
    format!("status {:?}\n--- stdout\n{}\n--- stderr\n{}", o.status.code(), String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn write(path: &Path, body: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, body).unwrap();
}

impl Project {
    fn new(main: &str) -> Project {
        let tmp = tempfile::TempDir::new().unwrap();
        let base = tmp.path();
        write(&base.join("probe/Cargo.toml"), "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
        write(&base.join("probe/src/lib.rs"), PROBE_LIB);
        write(
            &base.join("probe_testing/Cargo.toml"),
            "[package]\nname = \"probe_testing\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nprobe = { path = \"../probe\" }\n",
        );
        write(&base.join("probe_testing/src/lib.rs"), PROBE_TESTING_LIB);
        let root = base.join("app");
        write(
            &root.join("wj.toml"),
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\n\n[dependencies]\nprobe = { path = \"../probe\" }\n\n[dev-dependencies]\nprobe_testing = { path = \"../probe_testing\" }\n\n[capabilities]\nffi = [\"probe\", \"probe_testing\"]\n",
        );
        write(&root.join("rust/probe.wji"), PROBE_SURFACE);
        write(&root.join("rust/probe_testing.wji"), PROBE_TESTING_SURFACE);
        write(&root.join("tests/fake_test.wj"), FAKE_TEST);
        write(&root.join("src/main.wj"), main);
        let cache = base.join("wjcache");
        std::fs::create_dir_all(&cache).unwrap();
        Project { _tmp: tmp, root, cache }
    }

    fn wj(&self, args: &[&str]) -> Output {
        Command::new(WJ)
            .args(args)
            .current_dir(&self.root)
            .env_remove("WJ_CAPS")
            .env_remove("WJ_AGENT")
            .env("WJ_CARGO_TARGET_ROOT", &self.cache)
            .output()
            .unwrap()
    }

    fn set_main(&self, main: &str) {
        write(&self.root.join("src/main.wj"), main);
    }

    /// The crate host build directories in the private cache: `(dir, Cargo.toml, generated shim src/main.rs)`.
    fn hosts(&self) -> Vec<(PathBuf, String, String)> {
        let dir = self.cache.join("host").join("crates");
        let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
        let mut out: Vec<_> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.join("src/main.rs").is_file())
            .map(|p| {
                let manifest = std::fs::read_to_string(p.join("Cargo.toml")).unwrap_or_default();
                let shim = std::fs::read_to_string(p.join("src/main.rs")).unwrap();
                (p, manifest, shim)
            })
            .collect();
        out.sort();
        out
    }
}

fn assert_refused_as_dev_dependency(o: &Output) {
    let t = text(o);
    assert!(!o.status.success(), "a run of a program calling probe_testing must be refused\n{t}");
    assert!(t.contains("probe_testing") && t.contains("dev-dependency"), "the refusal must name probe_testing as a dev-dependency\n{t}");
}

#[test]
fn interpreted_test_reaches_probe_through_the_dev_dependency_with_debug_assertions() {
    let p = Project::new(RUN_MAIN);
    let o = p.wj(&["test", "--interpret", "tests"]);
    let t = text(&o);
    assert!(o.status.success() && t.contains("2 passed"), "{t}");
}

#[test]
fn compiled_test_reaches_probe_through_the_dev_dependency() {
    let p = Project::new(RUN_MAIN);
    let o = p.wj(&["test", "--compiled", "tests"]);
    let t = text(&o);
    assert!(o.status.success() && t.contains("2 passed"), "{t}");
}

#[test]
fn a_run_calling_a_dev_dependency_is_refused_naming_it() {
    let p = Project::new(DEV_MAIN);
    assert_refused_as_dev_dependency(&p.wj(&["run", "--interpret", "--no-lint"]));
    let check = p.wj(&["check", "--json", "src/main.wj"]);
    assert!(String::from_utf8_lossy(&check.stdout).contains("\"WJ0224\""), "{}", text(&check));
    let out = p.root.join("out");
    let build = p.wj(&["build", ".", "-o", out.to_str().unwrap(), "--no-cargo"]);
    assert_refused_as_dev_dependency(&build);
}

#[test]
fn the_run_host_shim_never_names_the_dev_dependency_and_the_test_host_does() {
    let p = Project::new(RUN_MAIN);
    let run = p.wj(&["run", "--interpret", "--no-lint"]);
    assert!(run.status.success(), "{}", text(&run));
    // the run host is a release build: the `#[cfg(debug_assertions)]` item is compiled out
    assert_eq!(String::from_utf8_lossy(&run.stdout), "main off\n", "{}", text(&run));
    let run_hosts = p.hosts();
    assert!(!run_hosts.is_empty(), "no run host was built");
    p.set_main(DEV_MAIN);
    assert_refused_as_dev_dependency(&p.wj(&["run", "--interpret", "--no-lint"]));
    let hosts = p.hosts();
    for (dir, manifest, shim) in &hosts {
        assert!(
            !shim.contains("probe_testing") && !manifest.contains("probe_testing"),
            "a run host names the dev-dependency: {}\n{manifest}\n{shim}",
            dir.display()
        );
    }
    let test = p.wj(&["test", "--interpret", "tests"]);
    assert!(test.status.success(), "{}", text(&test));
    let test_hosts: Vec<_> = p.hosts().into_iter().filter(|h| !hosts.contains(h)).collect();
    assert_eq!(test_hosts.len(), 1, "one test host: {:?}", test_hosts.iter().map(|h| &h.0).collect::<Vec<_>>());
    let (dir, manifest, shim) = &test_hosts[0];
    assert!(shim.contains("::probe_testing::open_fake(") && shim.contains("impl Wire for ::probe::Device"), "{}\n{shim}", dir.display());
    assert!(manifest.contains("probe_testing") && manifest.contains("debug-assertions = true"), "{}\n{manifest}", dir.display());
}

#[test]
fn a_release_build_compiles_the_debug_assertions_item_out() {
    let p = Project::new(RUN_MAIN);
    let out = p.root.join("out");
    let o = p.wj(&["build", ".", "-o", out.to_str().unwrap(), "--no-cargo"]);
    assert!(o.status.success(), "{}", text(&o));
    let target = std::env::var_os("WJ_INTEROP_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|| p.root.join("target"));
    let run = Command::new("cargo")
        .args(["run", "--release", "--quiet", "--offline", "--manifest-path"])
        .arg(out.join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", &target)
        .env("CARGO_PROFILE_RELEASE_LTO", "false")
        .output()
        .unwrap();
    assert!(run.status.success(), "{}", text(&run));
    assert_eq!(String::from_utf8_lossy(&run.stdout), "main off\n", "{}", text(&run));
}
