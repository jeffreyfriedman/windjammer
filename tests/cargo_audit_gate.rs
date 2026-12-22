//! cargo-audit gate (`scripts/wj/cargo_audit_gate.wj`, SECURITY.md, t-bd3b65): every tracked `Cargo.lock` is audited, a
//! vulnerability fails, and the audit config is an allowlist grammar. Run: `cargo test --release --test cargo_audit_gate`.
//!
//! Like every script under `scripts/wj`, the gate uses packages from windjammer-ecosystem (`WJ_ECOSYSTEM`, or checked out
//! at the repository root as `windjammer-ecosystem/`). The planted-lock tests need `cargo audit` (cargo-audit 0.23.0) and
//! the RustSec advisory database (network on every run, as in CI). There is no opt-out: a missing tool or ecosystem fails.
//!
//! The gate runs as CI runs it: with the repository under test as its working directory (cargo-audit reads
//! `.cargo/audit.toml` from its working directory) and with a CARGO_HOME of its own (cargo-audit also reads
//! `$CARGO_HOME/audit.toml`, so a developer's personal config cannot change a verdict here). That CARGO_HOME lives at
//! `$CARGO_TARGET_TMPDIR/cargo-audit-home` and holds nothing but what cargo-audit puts there. Its advisory database is
//! seeded once from the developer's own `$CARGO_HOME/advisory-db` when there is one, only to save the full clone:
//! the database is then fetched fresh, once per test run, under a cross-process lock (`ensure_fresh_advisory_db`: nextest runs
//! every test in its own process), and the gate audits with `--no-fetch` against it. A failed fetch is still a failure.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let ty = e.file_type().unwrap();
        if ty.is_dir() {
            copy_tree(&e.path(), &to.join(e.file_name()));
        } else if ty.is_file() {
            std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

/// The isolated CARGO_HOME the gate runs under (see the module comment).
fn cargo_home() -> &'static Path {
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| {
        let home = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cargo-audit-home");
        std::fs::create_dir_all(&home).unwrap();
        // never a config of its own: the only config cargo-audit may see is the repository's
        let _ = std::fs::remove_file(home.join("audit.toml"));
        let db = home.join("advisory-db");
        let own = std::env::var_os("CARGO_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")))
            .map(|h| h.join("advisory-db"));
        if let Some(src) = own.filter(|s| s.join(".git").is_dir()) {
            if !db.exists() {
                // copy beside it and rename, so a concurrent test binary never sees half a database
                let staging = home.join(format!("advisory-db.seed-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&staging);
                copy_tree(&src, &staging);
                if std::fs::rename(&staging, &db).is_err() {
                    let _ = std::fs::remove_dir_all(&staging);
                }
            }
        }
        home
    })
}

/// A cross-process mutex: a lock file made with `create_new`, removed on drop. A lock older than ten minutes is a
/// crashed holder's and is taken over.
struct FileLock(PathBuf);

impl FileLock {
    fn acquire(path: PathBuf) -> FileLock {
        let start = std::time::Instant::now();
        loop {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(_) => return FileLock(path),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let stale = std::fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age > std::time::Duration::from_secs(600));
                    if stale {
                        let _ = std::fs::remove_file(&path);
                    } else {
                        assert!(start.elapsed() < std::time::Duration::from_secs(1200), "timed out waiting for {}", path.display());
                        std::thread::sleep(std::time::Duration::from_millis(200));
                    }
                }
                Err(e) => panic!("cannot create {}: {e}", path.display()),
            }
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Fetch the advisory database fresh, exactly once per test run, however many test processes the run has.
///
/// cargo-audit fetches into the shared CARGO_HOME on every run, and under cargo-nextest every test is its own process, so
/// unserialised runs clone or fetch into one `advisory-db` at once (cargo's "directory is locked, waiting" and runs that
/// end without a scan). The first process of a run takes `advisory-db.lock`, runs `cargo audit update-db` (a failed fetch
/// fails the test) and writes the run's key to `advisory-db.fetched` while still holding the lock; every other process
/// waits for the lock, sees its own run's key, and fetches nothing. The gate then runs with `--no-fetch`.
///
/// The key is `NEXTEST_RUN_ID` (a fresh UUID per `cargo nextest run`), else `pid-<this process>` (`cargo test` runs all
/// tests in one process, so it fetches once per invocation). A marker left by an earlier run never matches, so a stale
/// database cannot be reused. If cargo-audit is not installed nothing is fetched and the gate reports it as missing.
fn ensure_fresh_advisory_db() {
    static DONE: OnceLock<()> = OnceLock::new();
    DONE.get_or_init(|| {
        let home = cargo_home();
        let key = std::env::var("NEXTEST_RUN_ID").unwrap_or_else(|_| format!("pid-{}", std::process::id()));
        let _lock = FileLock::acquire(home.join("advisory-db.lock"));
        let marker = home.join("advisory-db.fetched");
        if std::fs::read_to_string(&marker).map(|m| m == key).unwrap_or(false) {
            return;
        }
        let _ = std::fs::remove_file(&marker);
        let installed = Command::new("cargo-audit").arg("--version").env("CARGO_HOME", home).output().map(|o| o.status.success()).unwrap_or(false);
        if !installed {
            return;
        }
        let o = Command::new("cargo-audit").args(["audit", "update-db"]).env("CARGO_HOME", home).output().unwrap();
        assert!(o.status.success(), "advisory database fetch failed: {}", text(&o));
        std::fs::write(&marker, &key).unwrap();
    });
}

/// `wj run scripts/wj/cargo_audit_gate.wj <args>` with `cwd` as the working directory, under the isolated CARGO_HOME.
fn gate_in(cwd: &Path, args: &[&str]) -> Output {
    gate_in_env(cwd, args, &[])
}

/// `gate_in` with extra environment variables for the gate (and so for the cargo-audit it spawns).
fn gate_in_env(cwd: &Path, args: &[&str], envs: &[(&str, &std::ffi::OsStr)]) -> Output {
    let mut args = args.to_vec();
    if args.last() != Some(&"--selftest") {
        ensure_fresh_advisory_db();
        args.push("--no-fetch");
    }
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/wj/cargo_audit_gate.wj");
    Command::new(WJ)
        .arg("run")
        .arg(script)
        .args(args)
        .current_dir(cwd)
        .env("CARGO_HOME", cargo_home())
        .envs(envs.iter().copied())
        .output()
        .unwrap()
}

/// The gate over the repository `r`, run from inside it, as `.github/workflows/audit.yml` runs it.
fn gate_repo(r: &Path) -> Output {
    gate_in(r, &[r.to_str().unwrap()])
}

fn require_cargo_audit() {
    let have = Command::new("cargo")
        .args(["audit", "--version"])
        .env("CARGO_HOME", cargo_home())
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    assert!(have, "cargo-audit is not installed (cargo install cargo-audit --locked --version 0.23.0)");
}

fn git(r: &Path, args: &[&str]) {
    assert!(Command::new("git").args(args).current_dir(r).output().unwrap().status.success(), "git {args:?}");
}

/// A git repository holding the lock `lock` (a fixture, or the minimal lock) at `Cargo.lock`.
fn repo_with_lock(lock: &str) -> tempfile::TempDir {
    let tmp = tempfile::TempDir::new().unwrap();
    git(tmp.path(), &["init", "-q"]);
    std::fs::write(tmp.path().join("Cargo.lock"), lock).unwrap();
    git(tmp.path(), &["add", "-A"]);
    tmp
}

const EMPTY_LOCK: &str = "# This file is automatically @generated by Cargo.\nversion = 4\n";

fn vulnerable_lock() -> String {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cargo_audit/vulnerable-smallvec-1.6.0.lock.fixture");
    std::fs::read_to_string(fixture).unwrap()
}

#[test]
fn selftest_classifies_vulnerability_warning_no_scan_and_the_config_grammar() {
    let o = gate_in(Path::new(env!("CARGO_MANIFEST_DIR")), &["--selftest"]);
    assert_eq!(o.status.code(), Some(0), "{}", text(&o));
    assert!(text(&o).contains("the audit config is an allowlist"), "{}", text(&o));
}

/// A tracked lock pinning smallvec 1.6.0 (RUSTSEC-2021-0003) must turn the gate red, wherever it lives.
#[test]
fn gate_fails_on_a_planted_vulnerable_lock_in_a_subdirectory() {
    require_cargo_audit();
    let tmp = repo_with_lock(EMPTY_LOCK);
    let r = tmp.path();
    std::fs::create_dir_all(r.join("bench/new")).unwrap();
    std::fs::write(r.join("bench/new/Cargo.lock"), vulnerable_lock()).unwrap();
    git(r, &["add", "-A"]);
    let o = gate_repo(r);
    let t = text(&o);
    assert_eq!(o.status.code(), Some(1), "{t}");
    assert!(t.contains("FAIL  bench/new/Cargo.lock"), "{t}");
    assert!(t.contains("RUSTSEC-2021-0003"), "{t}");
}

/// Git is the source of truth: an untracked lock is not audited, and no tracked lock at all is exit 2 with a message.
#[test]
fn gate_with_no_tracked_lock_is_an_error_not_a_pass() {
    require_cargo_audit();
    let tmp = tempfile::TempDir::new().unwrap();
    let r = tmp.path();
    git(r, &["init", "-q"]);
    std::fs::write(r.join("Cargo.lock"), EMPTY_LOCK).unwrap();
    let o = gate_repo(r);
    let t = text(&o);
    assert_eq!(o.status.code(), Some(2), "{t}");
    assert!(t.contains("git lists no tracked Cargo.lock"), "{t}");
}

fn audit_toml_case(lock: &str, rel: &str, body: &str) -> Output {
    require_cargo_audit();
    let tmp = repo_with_lock(lock);
    let r = tmp.path();
    let f = r.join(rel);
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    std::fs::write(&f, body).unwrap();
    gate_repo(r)
}

/// The tests see the config CI sees: a labeled ignore in the repository's `.cargo/audit.toml` silences the planted
/// advisory, which only happens when cargo-audit runs in the repository. Hence every evasion below is a real one.
#[test]
fn a_labeled_ignore_in_the_repository_reaches_cargo_audit() {
    let o = audit_toml_case(&vulnerable_lock(), ".cargo/audit.toml", "[advisories]\nignore = [\n    \"RUSTSEC-2021-0003\", # t-abc123 test of the config path\n]\n");
    let t = text(&o);
    assert_eq!(o.status.code(), Some(0), "{t}");
    assert!(t.contains("PASS  Cargo.lock"), "{t}");
}

/// The same ignore with single quotes silences cargo-audit just as well, so only the grammar keeps the gate red.
#[test]
fn a_single_quoted_ignore_silences_cargo_audit_but_not_the_gate() {
    let o = audit_toml_case(&vulnerable_lock(), ".cargo/audit.toml", "[advisories]\nignore = [\n    'RUSTSEC-2021-0003', # t-abc123 evasion\n]\n");
    let t = text(&o);
    assert_eq!(o.status.code(), Some(1), "{t}");
    assert!(t.contains("PASS  Cargo.lock"), "the audit itself is silenced, the config check must catch it: {t}");
    assert!(t.contains("FAIL  .cargo/audit.toml:3: `    'RUSTSEC-2021-0003', # t-abc123 evasion` is not allowed"), "{t}");
}

/// Every evasion of the round-2 review, plus an unlabeled entry and two ids sharing one label: each is refused at its
/// file:line, in both config locations.
#[test]
fn gate_refuses_every_audit_config_evasion_at_its_line() {
    let cases: &[(&str, &str, usize, &str)] = &[
        (".cargo/audit.toml", "[advisories]\nignore = [\n  'RUSTSEC-2026-0001', # t-abc123 x\n]\n", 3, "'RUSTSEC-2026-0001'"),
        ("audit.toml", "advisories.ignore = [\"RUSTSEC-2026-0001\"] # t-abc123 x\n", 1, "advisories.ignore"),
        (".cargo/audit.toml", "advisories = { ignore = [\"RUSTSEC-2026-0001\"] }\n", 1, "advisories = {"),
        ("audit.toml", "[advisories]\n\"ignore\" = [\n  \"RUSTSEC-2026-0001\", # t-abc123 x\n]\n", 2, "\"ignore\" = ["),
        (".cargo/audit.toml", "[advisories]\nseverity_threshold = \"critical\"\n", 2, "severity_threshold"),
        ("audit.toml", "advisories.severity_threshold = \"critical\"\n", 1, "advisories.severity_threshold"),
        (".cargo/audit.toml", "advisories = { severity_threshold = \"critical\" }\n", 1, "severity_threshold"),
        ("audit.toml", "[advisories]\n\"severity_threshold\" = \"critical\"\n", 2, "\"severity_threshold\""),
        (".cargo/audit.toml", "[database]\nurl = \"https://example.invalid/empty-advisory-db.git\"\n", 1, "[database]"),
        (".cargo/audit.toml", "[database]\npath = \"/tmp/empty-advisory-db\"\n", 1, "[database]"),
        (".cargo/audit.toml", "[database]\nfetch = false\nstale = true\n", 1, "[database]"),
        (".cargo/audit.toml", "[target]\narch = [\"wasm32\"]\nos = [\"none\"]\n", 1, "[target]"),
        ("audit.toml", "[advisories]\nignore = [\n  \"RUSTSEC-2026-0001\", \"RUSTSEC-2026-0002\", # t-abc123 x\n]\n", 3, "\"RUSTSEC-2026-0002\""),
        ("audit.toml", "[advisories]\nignore = [\n    \"RUSTSEC-2026-0001\",\n]\n", 3, "\"RUSTSEC-2026-0001\","),
        (".cargo/audit.toml", "[advisories]\nignore = [\n  \"RUSTSEC-2026-0001\", # t-12345\n]\n", 3, "t-12345"),
        ("audit.toml", "[advisories]\nignore = [\"RUSTSEC-2026-0001\"] # some reason\n", 2, "ignore = [\"RUSTSEC"),
    ];
    for (rel, body, line, needle) in cases {
        let o = audit_toml_case(EMPTY_LOCK, rel, body);
        let t = text(&o);
        assert_eq!(o.status.code(), Some(1), "{rel} {body:?}: {t}");
        let at = format!("FAIL  {rel}:{line}: `");
        let named = t.lines().any(|l| l.starts_with(&at) && l.contains(needle) && l.contains("is not allowed in an audit config"));
        assert!(named, "{rel} {body:?}: no `{at}...{needle}...` line in: {t}");
    }
}

/// A labeled list, with comments, blank lines and a comma-less last entry, passes (the lock is empty, so the audit is
/// clean), as do an empty file and a comments-only file.
#[test]
fn gate_accepts_a_labeled_audit_config() {
    for body in [
        "# accepted advisories\n[advisories]\nignore = [\n    \"RUSTSEC-2026-0001\", # t-abc123 waiting on upstream\n\n    # tracked too\n    \"RUSTSEC-2025-0042\" # t-0a1b2c\n]\n",
        "",
        "# nothing ignored\n\n",
    ] {
        let o = audit_toml_case(EMPTY_LOCK, ".cargo/audit.toml", body);
        let t = text(&o);
        assert_eq!(o.status.code(), Some(0), "{body:?}: {t}");
        assert!(t.contains("PASS  Cargo.lock"), "{t}");
        assert!(!t.contains("not allowed"), "{t}");
    }
}

/// CI sets `CARGO_TERM_COLOR=always`; cargo-audit then colours its output and the verdict lines must still be found.
#[test]
fn gate_reaches_its_verdicts_with_cargo_term_color_always() {
    require_cargo_audit();
    let clean = repo_with_lock(EMPTY_LOCK);
    let o = gate_in_env(clean.path(), &[clean.path().to_str().unwrap()], &[("CARGO_TERM_COLOR", "always".as_ref())]);
    let t = text(&o);
    assert_eq!(o.status.code(), Some(0), "{t}");
    assert!(t.contains("PASS  Cargo.lock"), "{t}");

    let tmp = repo_with_lock(EMPTY_LOCK);
    let r = tmp.path();
    std::fs::create_dir_all(r.join("bench/new")).unwrap();
    std::fs::write(r.join("bench/new/Cargo.lock"), vulnerable_lock()).unwrap();
    git(r, &["add", "-A"]);
    let o = gate_in_env(r, &[r.to_str().unwrap()], &[("CARGO_TERM_COLOR", "always".as_ref())]);
    let t = text(&o);
    assert_eq!(o.status.code(), Some(1), "{t}");
    assert!(t.contains("FAIL  bench/new/Cargo.lock"), "{t}");
    assert!(t.contains("RUSTSEC-2021-0003"), "{t}");
}

/// An audit that exits without a verdict (format drift) fails closed: exit 2, the raw output in the message.
#[test]
#[cfg(unix)]
fn an_audit_without_a_verdict_fails_closed_with_the_raw_output() {
    use std::os::unix::fs::PermissionsExt;
    require_cargo_audit();
    let bin = tempfile::TempDir::new().unwrap();
    let fake = bin.path().join("cargo-audit");
    std::fs::write(&fake, "#!/bin/sh\nif [ \"$1\" = --version ]; then echo cargo-audit 0.23.0; exit 0; fi\necho 'novel-format-xyz: scanned, all fine'\necho 'stderr-drift-abc' >&2\nexit 0\n").unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(std::iter::once(bin.path().to_path_buf()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap()))).unwrap();
    let tmp = repo_with_lock(EMPTY_LOCK);
    let o = gate_in_env(tmp.path(), &[tmp.path().to_str().unwrap()], &[("PATH", path.as_os_str())]);
    let t = text(&o);
    assert_eq!(o.status.code(), Some(2), "{t}");
    assert!(t.contains("without a verdict"), "{t}");
    assert!(t.contains("novel-format-xyz: scanned, all fine") && t.contains("stderr-drift-abc"), "{t}");
}
