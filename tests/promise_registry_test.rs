//! Promise registry gate: every user-facing promise has acceptance tests that run through the
//! installed `wj` binary, including at least one NEGATIVE case (bad input rejected / diagnosed).
//!
//! Promises: every `wj` subcommand and long flag (read from the clap tree, so adding a flag forces
//! a registry entry and tests), every code in docs/reference/errors.md, and every feature statement
//! registered in docs/promises.toml (with a verbatim quote of its source). Acceptance cases live in
//! tests/promises/*.toml; which CLI promises a case covers is derived from clap's own parse of its
//! arguments, which codes it covers from its expected output, never from a hand-written claim.
//! `pending` promises are a ratchet (`max_pending` may only shrink). See docs/testing/INVARIANTS.md.

#[allow(dead_code)]
#[path = "../src/bin/wj_cli_args.rs"]
mod wj_cli_args;

#[allow(dead_code)]
#[path = "common/installed_sandbox.rs"]
mod installed_sandbox;

#[allow(dead_code)]
#[path = "common/scratch.rs"]
mod scratch;

#[path = "common/promise/mod.rs"]
mod promise;

use clap::CommandFactory;
use installed_sandbox::{real_wj, Sandbox};
use promise::model::{self, Case, Registry};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The reference pages and `llms.txt` are gitignored build output: build them once per run with `wj-docs build`,
/// as the docs pipelines do, before any promise source is read.
fn root() -> PathBuf {
    static BUILT: std::sync::Once = std::sync::Once::new();
    BUILT.call_once(|| {
        let ok = std::process::Command::new(env!("CARGO_BIN_EXE_wj-docs"))
            .arg("build")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(ok, "`wj-docs build` failed");
    });
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn cli() -> clap::Command {
    wj_cli_args::Cli::command()
}

fn derived_ids(root: &Path) -> BTreeMap<String, String> {
    let mut ids = model::cli_promises(&cli());
    for c in model::code_promises(root) {
        ids.insert(c, String::new());
    }
    ids
}

#[test]
fn registry_lists_every_cli_flag_and_documented_code() {
    let reg = model::load_registry(&root());
    let have: BTreeSet<String> = reg.promises.iter().map(|p| p.id.clone()).collect();
    let derived = derived_ids(&root());
    let missing: Vec<_> = derived.keys().filter(|id| !have.contains(*id)).collect();
    let stale: Vec<_> = have
        .iter()
        .filter(|id| (id.starts_with("wj ") || id.starts_with("code ")) && !derived.contains_key(*id))
        .collect();
    if !missing.is_empty() && std::env::var("PROMISES_BLESS").is_ok() {
        let mut text = std::fs::read_to_string(root().join("docs/promises.toml")).unwrap();
        for id in &missing {
            let st = derived[*id].replace('"', "'");
            text.push_str(&format!("\n[[promise]]\nid = {id:?}\nstatement = {st:?}\npending = \"no acceptance cases yet\"\n"));
        }
        std::fs::write(root().join("docs/promises.toml"), text).unwrap();
        return;
    }
    assert!(
        missing.is_empty(),
        "new promises without a registry entry in docs/promises.toml (a new flag/command/code needs acceptance tests):\n  {}\n\
         Add [[promise]] entries and cases in tests/promises/ (PROMISES_BLESS=1 appends them as pending).",
        missing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n  ")
    );
    assert!(stale.is_empty(), "registry promises that no longer exist (removed flag/code?): {stale:?}");
}

#[test]
fn feature_promises_still_quote_their_source() {
    let reg = model::load_registry(&root());
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut problems = Vec::new();
    for p in reg.promises.iter().filter(|p| p.id.starts_with("feature ")) {
        let (Some(src), Some(q)) = (&p.source, &p.quote) else {
            problems.push(format!("{}: features need `source` and `quote`", p.id));
            continue;
        };
        let text = std::fs::read_to_string(root().join(src)).unwrap_or_default();
        if !norm(&text).contains(&norm(q)) {
            problems.push(format!("{}: {src} no longer says {q:?}: update or retire the promise", p.id));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// `id -> (positive cases, negative cases)`.
fn coverage(reg: &Registry, cases: &[(String, Case)]) -> BTreeMap<String, (usize, usize)> {
    let codes: BTreeSet<String> = reg.promises.iter().filter(|p| p.id.starts_with("code ")).map(|p| p.id.clone()).collect();
    let mut cov: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let c = cli();
    for (_, case) in cases.iter().filter(|(_, c)| c.xfail.is_none()) {
        let mut ids = model::covered_cli(&c, &case.args);
        ids.extend(case.covers.iter().cloned());
        if case.is_negative() {
            ids.extend(model::covered_codes(case, &codes));
        }
        for id in ids {
            let e = cov.entry(id).or_default();
            if case.is_negative() {
                e.1 += 1
            } else {
                e.0 += 1
            }
        }
    }
    cov
}

fn satisfied(id: &str, (pos, neg): (usize, usize)) -> bool {
    if id.starts_with("code ") {
        neg > 0
    } else {
        pos > 0 && neg > 0
    }
}

/// Problems with the registry/case pairing (pure, so the self-tests can feed it broken inputs).
fn audit(reg: &Registry, cases: &[(String, Case)]) -> Vec<String> {
    let cov = coverage(reg, cases);
    let mut problems = Vec::new();
    let known: BTreeSet<&str> = reg.promises.iter().map(|p| p.id.as_str()).collect();
    for (file, c) in cases {
        if !matches!(c.polarity.as_str(), "positive" | "negative") {
            problems.push(format!("{file}: {}: polarity must be positive|negative", c.name));
        }
        for id in &c.covers {
            if !known.contains(id.as_str()) {
                problems.push(format!("{file}: {}: covers unknown promise {id:?}", c.name));
            }
        }
        if c.is_negative() && c.exit == Some(0) && c.expected_texts().next().is_none() {
            problems.push(format!("{file}: {}: a negative case that exits 0 must name the diagnostic it expects", c.name));
        }
    }
    let mut pending = 0;
    for p in &reg.promises {
        let got = cov.get(&p.id).copied().unwrap_or((0, 0));
        match (&p.pending, satisfied(&p.id, got)) {
            (Some(_), true) => problems.push(format!("{}: now has positive+negative cases: remove `pending`", p.id)),
            (Some(_), false) => pending += 1,
            (None, false) => problems.push(format!("{}: needs >=1 positive and >=1 negative acceptance case (has {} / {})", p.id, got.0, got.1)),
            (None, true) => {}
        }
    }
    if pending > reg.max_pending {
        problems.push(format!("{pending} pending promises > max_pending {} (the ratchet only shrinks: add tests instead)", reg.max_pending));
    } else if pending < reg.max_pending {
        problems.push(format!("only {pending} pending promises: lower max_pending in docs/promises.toml to {pending}"));
    }
    problems
}

#[test]
fn every_promise_has_positive_and_negative_acceptance_cases() {
    let problems = audit(&model::load_registry(&root()), &model::load_cases(&root()));
    assert!(problems.is_empty(), "promise registry:\n{}", problems.join("\n"));
}

/// What [`run_all`] found: the broken promises, and the cases it did not run because they are built from another
/// platform's files or tools (`os = ...`). The skipped names are printed too, so a Windows run never passes for a full
/// run.
struct RunReport {
    fails: Vec<String>,
    skipped_on_this_os: Vec<String>,
}

fn run_all(sb: &Sandbox, cases: &[(String, Case)]) -> RunReport {
    let cargo = std::env::var("WJ_PROMISES_CARGO").is_ok();
    let (here, elsewhere): (Vec<&(String, Case)>, Vec<&(String, Case)>) = cases.iter().partition(|(_, c)| c.runs_on_this_os());
    let skipped_on_this_os: Vec<String> = elsewhere.iter().map(|(file, c)| format!("{file}: {}", c.name)).collect();
    if !skipped_on_this_os.is_empty() {
        // Straight to the stderr handle, not `eprintln!`: the test harness captures the macro's output from a passing
        // test, and a passing run is exactly the one that must not look like a full run.
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), "{} cases skipped on this OS:\n  {}", skipped_on_this_os.len(), skipped_on_this_os.join("\n  "));
    }
    let runnable: Vec<&(String, Case)> = here.into_iter().filter(|(_, c)| cargo || c.needs.as_deref() != Some("cargo")).collect();
    if runnable.iter().any(|(_, c)| c.needs.is_some()) {
        if let Err(msg) = promise::runner::require_toolchain() {
            return RunReport { fails: vec![msg], skipped_on_this_os };
        }
    }
    let fails = std::sync::Mutex::new(Vec::new());
    let run_chunk = |chunk: &[&(String, Case)]| {
        for (file, c) in chunk {
            match (promise::runner::run_case(sb, c), &c.xfail) {
                (Err(e), None) => fails.lock().unwrap().push(format!("{file}: {} ({}):\n{e}", c.name, c.polarity)),
                (Ok(()), Some(bug)) => fails.lock().unwrap().push(format!("{file}: {}: xfail case now passes ({bug}): remove `xfail`", c.name)),
                _ => {}
            }
        }
    };
    // Cases run in parallel. `wj clean` / `wj cache` cases get a private HOME and cache root (see `run_case`), so
    // they cannot delete the shared tree under the cargo-building cases; those share one warm cache concurrently
    // (cargo serializes on the target directory's own lock).
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let Some(case) = runnable.get(i) else { break };
                run_chunk(std::slice::from_ref(case));
            });
        }
    });
    RunReport { fails: fails.into_inner().unwrap(), skipped_on_this_os }
}

#[test]
fn acceptance_cases_hold_for_the_installed_binary() {
    let sb = Sandbox::new(&real_wj());
    let cases = model::load_cases(&root());
    assert!(cases.len() > 50, "only {} acceptance cases", cases.len());
    let RunReport { fails, skipped_on_this_os } = run_all(&sb, &cases);
    assert!(fails.is_empty(), "{} broken promises:\n\n{}", fails.len(), fails.join("\n\n"));
    let gated_elsewhere = cases.iter().filter(|(_, c)| c.os.is_some() && !c.runs_on_this_os()).count();
    assert_eq!(skipped_on_this_os.len(), gated_elsewhere, "every OS-gated case for another platform is reported as skipped");
}

#[test]
fn every_documented_code_is_explained_by_wj_explain() {
    let sb = Sandbox::new(&real_wj());
    let mut bad = Vec::new();
    for id in model::code_promises(&root()) {
        let code = id.trim_start_matches("code ").to_string();
        let r = promise::runner::run_wj(&sb, &sb.cwds[0].1, &["explain".into(), code.clone()], None, &[]);
        if r.code != Some(0) || !r.stdout.contains(&code) {
            bad.push(format!("wj explain {code}: exit {:?} {}", r.code, r.stderr.lines().next().unwrap_or("")));
        }
    }
    assert!(bad.is_empty(), "documented codes that `wj explain` cannot explain:\n{}", bad.join("\n"));
}

// ------------------------------------------------------------------------------------------
// Docs may only mention `wj` commands and flags that exist.
// ------------------------------------------------------------------------------------------

const DOCS: [&str; 8] = ["README.md", "docs/WHY.md", "docs/agent/WINDJAMMER_FOR_AGENTS.md", "docs/agent/WINDJAMMER_REFERENCE.md", "llms.txt", "AGENTS.md", "docs/README.md", "docs/index.md"];

/// `wj ...` invocations in inline code spans and fenced shell lines.
fn wj_mentions(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let l = line.trim_start().trim_start_matches("$ ");
        if l.starts_with("wj ") {
            out.push(l.to_string());
        }
        for (i, span) in line.split('`').enumerate() {
            if i % 2 == 1 && span.starts_with("wj ") {
                out.push(span.to_string());
            }
        }
    }
    out
}

/// Unknown subcommand or long flag in one mention, if any. Values/placeholders are not checked.
fn bad_mention(cli: &clap::Command, mention: &str) -> Option<String> {
    let toks: Vec<&str> = mention.split_whitespace().skip(1).take_while(|t| !matches!(*t, "|" | "&&" | ";" | "#" | ">" | "2>&1")).collect();
    let first = toks.first()?;
    if first.starts_with('-') || first.starts_with('<') || first.chars().next().is_some_and(|c| c.is_uppercase()) {
        return None; // `wj --version`, `wj <cmd>`, `wj FILE` placeholders
    }
    let mut sub = cli.find_subcommand(first).cloned()?;
    for t in &toks[1..] {
        if sub.get_name() == "run" && t.ends_with(".wj") {
            break; // everything after the program file belongs to the script, not to `wj run`
        }
        if let Some(s) = sub.find_subcommand(t).cloned() {
            sub = s;
            continue;
        }
        if let Some(l) = t.strip_prefix("--") {
            let l = l.split('=').next().unwrap().trim_end_matches(['`', ',', ')', '.']);
            if !l.is_empty() && !matches!(l, "help" | "version") && !sub.get_arguments().any(|a| a.get_long() == Some(l)) {
                return Some(format!("`wj {}` has no flag --{l}", sub.get_name()));
            }
        }
    }
    None
}

fn unknown_subcommand(cli: &clap::Command, mention: &str) -> Option<String> {
    let first = mention.split_whitespace().nth(1)?;
    let looks_like_cmd = first.chars().all(|c| c.is_ascii_lowercase() || c == '-') && !first.starts_with('-');
    (looks_like_cmd && cli.find_subcommand(first).is_none()).then(|| format!("`wj {first}` is not a wj subcommand"))
}

#[test]
fn docs_mention_only_real_wj_commands_and_flags() {
    let c = cli();
    let mut bad = Vec::new();
    for d in DOCS {
        let Ok(text) = std::fs::read_to_string(root().join(d)) else { continue };
        for m in wj_mentions(&text) {
            if let Some(e) = unknown_subcommand(&c, &m).or_else(|| bad_mention(&c, &m)) {
                bad.push(format!("{d}: {m:?}: {e}"));
            }
        }
    }
    assert!(bad.is_empty(), "docs promise commands/flags that `wj` does not have:\n{}", bad.join("\n"));
}

// ------------------------------------------------------------------------------------------
// Mutation self-tests: the gate must fail on a broken binary and on a broken registry.
// ------------------------------------------------------------------------------------------

/// A "binary" that runs the real wj but always exits 0: every negative case must catch it.
fn always_succeeds_mutant(dir: &Path) -> PathBuf {
    let p = dir.join("wj-mutant");
    std::fs::write(&p, format!("#!/bin/sh\n\"{}\" \"$@\"\nexit 0\n", real_wj().display())).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    p
}

#[cfg(unix)]
#[test]
fn selftest_mutant_that_never_fails_is_caught_by_negative_cases() {
    let tmp = tempfile::TempDir::new().unwrap();
    let sb = Sandbox::new(&always_succeeds_mutant(tmp.path()));
    let cases: Vec<(String, Case)> = model::load_cases(&root()).into_iter().filter(|(_, c)| c.is_negative() && c.needs.is_none() && c.xfail.is_none() && c.exit != Some(0)).take(12).collect();
    assert!(cases.len() >= 10, "need negative cases to run the self-test");
    let fails = run_all(&sb, &cases).fails;
    assert_eq!(fails.len(), cases.len(), "every negative case must reject the always-exit-0 mutant");
}

/// The first Unix system path a case names (`/etc/hosts`, `/usr/bin/grep`, `/bin/sh`), if any. Such a case cannot
/// pass on Windows however correct `wj` is. `/dev/stdin`, `/dev/stdout` and `/dev/stderr` are not on the list: they are
/// Windjammer's documented portable console paths, so a case that fails on them on Windows is a real bug (an `xfail`),
/// not Unix data.
///
/// A `cmd '...'` oracle (`wj reduce --oracle`) that starts with a bare Unix tool (`grep`, `test`, `sh`) counts too: the
/// oracle runs through the platform shell, where those are not commands. The list is the tools the cases use or are
/// likely to; a tool missing from it is a gap of this lint, not a pass.
fn unix_system_path(c: &Case) -> Option<String> {
    const ROOTS: &[&str] = &[
        "/etc/", "/bin/", "/sbin/", "/usr/", "/lib/", "/dev/", "/proc/", "/sys/", "/tmp/", "/var/", "/opt/", "/home/", "/root/",
        "/mnt/", "/private/", "/Library/", "/System/",
    ];
    const PORTABLE: &[&str] = &["/dev/stdin", "/dev/stdout", "/dev/stderr"];
    const UNIX_TOOLS: &[&str] = &["grep", "egrep", "test", "[", "sh", "bash", "sed", "awk", "cat", "true", "false", "ls", "find", "head", "tail", "wc"];
    let texts = c
        .args
        .iter()
        .chain(c.setup.iter().flatten())
        .chain(c.cwd.iter())
        .chain(c.files.keys())
        .chain(c.files.values())
        .chain(c.stdin.iter())
        .chain(c.env.values())
        .chain(c.expected_texts())
        .chain(&c.output_lacks)
        .chain(&c.creates)
        .chain(&c.absent)
        .chain(c.file_has.keys())
        .chain(c.file_has.values());
    for t in texts {
        for (i, _) in t.char_indices().filter(|(_, ch)| *ch == '/') {
            let starts_token = i == 0 || matches!(t.as_bytes()[i - 1], b' ' | b'"' | b'\'' | b'=' | b'(' | b'[' | b':' | b',' | b'`' | b'\n' | b'\t');
            let rest = &t[i..];
            if starts_token && ROOTS.iter().any(|r| rest.starts_with(r)) && !PORTABLE.iter().any(|p| rest.starts_with(p)) {
                return Some(rest.split(|ch: char| ch.is_whitespace() || "\"'),:`]".contains(ch)).next().unwrap_or(rest).to_string());
            }
        }
        for (i, _) in t.match_indices("cmd '") {
            let tool = t[i + 5..].split_whitespace().next().unwrap_or("").trim_end_matches('\'');
            if UNIX_TOOLS.contains(&tool) {
                return Some(tool.to_string());
            }
        }
    }
    None
}

/// Unix-only probe data runs only on Unix (t-c58c93): a case that names a Unix system path must say `os = "unix"`,
/// or the Windows run reports it as a broken promise. Holds on every OS, so a new ungated case fails on Linux too.
#[test]
fn cases_naming_unix_system_paths_run_only_on_unix() {
    let cases = model::load_cases(&root());
    let mut problems = Vec::new();
    for (file, c) in &cases {
        c.runs_on_this_os(); // an unknown `os` value panics here, on every platform
        if let Some(path) = unix_system_path(c) {
            if c.os.as_deref() != Some("unix") {
                problems.push(format!("{file}: {:?} names {path} but lacks `os = \"unix\"`", c.name));
            }
        }
    }
    assert!(problems.is_empty(), "Unix-only cases that would run on Windows:\n{}", problems.join("\n"));
    let gated = cases.iter().filter(|(_, c)| c.os.is_some()).count();
    assert!(gated * 10 < cases.len(), "{gated} of {} cases are OS-gated: port them instead", cases.len());
}

#[test]
fn selftest_os_gate_and_unix_path_scan() {
    let mut c = case(&["reduce", "p", "--oracle", "cmd '/usr/bin/grep -rq x .'"], "positive").1;
    assert_eq!(unix_system_path(&c).as_deref(), Some("/usr/bin/grep"));
    assert!(c.runs_on_this_os());
    c.os = Some("unix".into());
    assert_eq!(c.runs_on_this_os(), cfg!(unix));
    c.os = Some("windows".into());
    assert_eq!(c.runs_on_this_os(), cfg!(windows));
    let mut c = case(&["run", "{w}/m.wj"], "positive").1;
    c.files.insert("m.wj".into(), "let t = fs::read_to_string(\"/etc/hosts\")".into());
    assert_eq!(unix_system_path(&c).as_deref(), Some("/etc/hosts"));
    // the documented console paths, project-relative paths and URLs are not Unix data
    c.files.insert("m.wj".into(), "fs::read_to_string(\"/dev/stdin\") {w}/usr/x https://h/etc/x a/bin/b".into());
    assert_eq!(unix_system_path(&c), None);
    // roots after `:`, `,`, `[` and a backquote; `cwd`, `creates` and `absent`; bare tools in a `cmd` oracle
    c.files.clear();
    for (field, text, found) in [
        ("env", "PATH=bin:/sbin/ip", "/sbin/ip"),
        ("env", "[/lib/x.so,/sys/y]", "/lib/x.so"),
        ("env", "see `/root/.profile`", "/root/.profile"),
        ("cwd", "/mnt/c", "/mnt/c"),
        ("creates", "/private/tmp/x", "/private/tmp/x"),
        ("absent", "/Library/Caches", "/Library/Caches"),
        ("args", "cmd 'grep -rq x .'", "grep"),
        ("args", "cmd 'test \"$WJ\" = x'", "test"),
    ] {
        let mut c = case(&["reduce", "{w}/p"], "positive").1;
        match field {
            "env" => drop(c.env.insert("V".into(), text.into())),
            "cwd" => c.cwd = Some(text.into()),
            "creates" => c.creates.push(text.into()),
            "absent" => c.absent.push(text.into()),
            _ => c.args.push(text.into()),
        }
        assert_eq!(unix_system_path(&c).as_deref(), Some(found), "{field} = {text:?}");
    }
    let c = case(&["reduce", "{w}/p", "--oracle", "cmd 'wj check .'"], "positive").1;
    assert_eq!(unix_system_path(&c), None, "a `cmd` oracle that runs wj is portable");
    let mut c = case(&["run", "{w}/m.wj"], "positive").1;
    c.os = Some("macos".into());
    assert!(std::panic::catch_unwind(|| c.runs_on_this_os()).is_err(), "an unknown os must be refused");
}

fn case(args: &[&str], polarity: &str) -> (String, Case) {
    ("t.toml".into(), Case { name: "t".into(), polarity: polarity.into(), args: args.iter().map(|s| s.to_string()).collect(), ..Default::default() })
}

fn promise(id: &str, pending: bool) -> model::Promise {
    model::Promise { id: id.into(), statement: String::new(), source: None, quote: None, pending: pending.then(|| "x".into()) }
}

/// A `{ path = ... }` needle matches a path printed with either separator, as one ordered fragment; a
/// plain string still matches byte for byte; a misspelled key is a parse error, not a silently different needle.
#[test]
fn selftest_path_needle_matches_either_separator_and_keeps_its_meaning() {
    let parsed: Case = toml::from_str("name = \"t\"\npolarity = \"positive\"\nargs = []\nstdout_has = [\"plain\", { path = \".wj/bin\" }]\n").unwrap();
    let [plain, path] = &parsed.stdout_has[..] else { panic!("{:?}", parsed.stdout_has) };
    assert!(matches!(plain, model::Needle::Text(_)) && matches!(path, model::Needle::Path(_)));
    let found = |n: &model::Needle, hay: &str| n.found_in(hay, n.text());
    assert!(found(path, r"installed wj -> C:\Users\u\.wj\bin\wj.exe"), "Windows separators");
    assert!(found(path, "installed wj -> /home/u/.wj/bin/wj"), "Unix separators");
    assert!(!found(path, r"C:\Users\u\.wj\other\bin"), "the fragment must appear whole and in order");
    assert!(!found(&model::Needle::Text(".wj/bin".into()), r"C:\Users\u\.wj\bin"), "a plain string is not path-aware");
    assert_eq!(parsed.expected_texts().collect::<Vec<_>>(), ["plain", ".wj/bin"]);
    let typo = toml::from_str::<Case>("name = \"t\"\npolarity = \"positive\"\nargs = []\nstdout_has = [{ pth = \".wj/bin\" }]\n");
    assert!(typo.is_err(), "a misspelled needle key must not parse");
}

#[test]
fn selftest_audit_rejects_missing_negative_and_loose_ratchet() {
    let reg = Registry { max_pending: 0, promises: vec![promise("wj check", false), promise("wj check --json", false)] };
    // Positive only: both promises lack a negative case.
    let p = audit(&reg, &[case(&["check", "--json", "x.wj"], "positive")]);
    assert_eq!(p.len(), 2, "{p:?}");
    // Negative for the subcommand but not for the flag.
    let p = audit(&reg, &[case(&["check", "--json", "x.wj"], "positive"), case(&["check", "bad.wj"], "negative")]);
    assert_eq!(p.len(), 1, "{p:?}");
    assert!(p[0].contains("wj check --json"));
    // Short flags count as their long name; a pending promise that gains tests must drop `pending`.
    let reg = Registry { max_pending: 1, promises: vec![promise("wj new", false), promise("wj new --template", true)] };
    let p = audit(&reg, &[case(&["new", "p", "-t", "lib"], "positive"), case(&["new", "p", "-t", "nope"], "negative")]);
    assert!(p.iter().any(|x| x.contains("remove `pending`")), "{p:?}");
    // max_pending higher than reality must be lowered.
    let reg = Registry { max_pending: 3, promises: vec![promise("wj new", true)] };
    assert!(audit(&reg, &[]).iter().any(|x| x.contains("lower max_pending")));
}

#[test]
fn selftest_new_flag_without_registry_entry_is_detected() {
    let mut c = cli();
    c = c.mut_subcommand("check", |s| s.arg(clap::Arg::new("brand-new").long("brand-new").action(clap::ArgAction::SetTrue)));
    assert!(model::cli_promises(&c).contains_key("wj check --brand-new"));
    assert!(!model::cli_promises(&cli()).contains_key("wj check --brand-new"));
}

#[test]
fn selftest_docs_scan_flags_unknown_commands() {
    let c = cli();
    assert!(unknown_subcommand(&c, "wj eject src out").is_some() || c.find_subcommand("eject").is_some());
    assert!(bad_mention(&c, "wj check --no-such-flag x.wj").is_some());
    assert!(bad_mention(&c, "wj check --json FILE").is_none());
    assert_eq!(wj_mentions("run `wj check --json f.wj` then\n$ wj run --interpret f.wj"), vec!["wj check --json f.wj".to_string(), "wj run --interpret f.wj".to_string()]);
}
