//! Capability gate (ADR-0021): every standard-library sink the program calls is checked against the
//! grant of the package that contains the call before it executes. The sink table and the grants live in
//! the semantic layer (`crate::ir::effect_facts`); this file only maps interpreter values to resources
//! and decides what a denial does (stop with exit status 126, or warn while the local profile is phased in).

use super::engine::Interpreter;
use super::error::{ErrorKind, RuntimeError, R};
use super::value::Value;
use crate::ir::effect_facts::grant::Grant;
use crate::ir::effect_facts::sinks::{self, Res};
use crate::ir::effect_facts::{CapLock, EffectKind, PackageGrants};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapMode {
    /// A denied sink stops the run (exit status 126).
    Enforce,
    /// A denied sink runs and prints a warning once (decision D1: warn, then enforce).
    Warn,
}

/// What the local profile does when no grant is given (ADR-0021 D1). The owner decided on 2026-10-19 to enforce it
/// from this release on (it was staged as warn-then-enforce at 0.51.0). `gate_for_run` reads only this constant;
/// `--caps warn|off` / `WJ_CAPS=warn|off` remain explicit opt-outs.
pub const LOCAL_PROFILE_MODE: CapMode = CapMode::Enforce;

/// What a gated write found: the checked handle, the finished operation, its error, or "do it by name" (no gate applies).
pub enum WriteOpen {
    File(std::fs::File),
    Copied(u64),
    Done,
    Failed(std::io::Error),
    ByName,
}

pub struct CapGate {
    /// The application's grant.
    pub grant: Grant,
    /// Dependency grants (crate name -> grant); empty unless dependencies are enforced.
    deps: BTreeMap<String, Grant>,
    default_dep: Option<Grant>,
    pub mode: CapMode,
    warned: HashSet<String>,
    /// Every effect kind the run exercised (checked), for the soundness gate (dynamic set within the static set).
    pub seen: BTreeSet<EffectKind>,
    /// `console` is granted without a scope: printing skips the check (only `seen` is recorded).
    console_open: bool,
    console_seen: bool,
    /// Nonzero while a capability value performs an operation it already validated (`std::cap`). Raised and lowered
    /// only by `Interpreter::cap_bypass` (shared so its guard can lower it again on unwind).
    pub(crate) bypass: Rc<Cell<u32>>,
    /// No `[capabilities]`, `--sandbox` or `--allow`: the project-directory default is in force (messages explain it).
    local_profile: bool,
    /// `wj test`: there are no `--allow` / `WJ_CAPS` knobs there, so messages offer only the `wj.toml` fix.
    for_tests: bool,
    /// Private per-run scratch directory (tests and the REPL): granted for reading and writing, returned by `env::temp_dir()`.
    scratch: Option<PathBuf>,
}

impl CapGate {
    /// The local profile (files inside `root`, plus time/random/console), enforced, as `wj run` uses with no `[capabilities]`.
    pub fn local(root: &Path) -> CapGate {
        let mut g = CapGate::new(Grant::local_profile(root), LOCAL_PROFILE_MODE);
        g.local_profile = true;
        g
    }

    /// The same gate for `wj test --interpret` (messages without the `wj run` flags).
    pub fn for_tests(mut self) -> CapGate {
        self.for_tests = true;
        self
    }

    /// Give the run a private scratch directory: `<dir>/**` is granted for reading and writing even when the project
    /// has a `[capabilities]` table, and `env::temp_dir()` returns it. Tests and the REPL use this instead of the
    /// shared system temp directory.
    pub fn with_scratch(mut self, dir: &Path) -> CapGate {
        let pattern = format!("{}/**", dir.display());
        self.grant.allow(EffectKind::FsRead, &pattern);
        self.grant.allow(EffectKind::FsWrite, &pattern);
        self.scratch = Some(dir.to_path_buf());
        self
    }

    pub fn new(grant: Grant, mode: CapMode) -> CapGate {
        let console_open = grant.check(&EffectKind::Console, None).is_ok()
            && grant
                .scope(&EffectKind::Console)
                .is_none_or(|s| matches!(s, crate::ir::effect_facts::Scope::Any));
        CapGate {
            grant,
            deps: BTreeMap::new(),
            default_dep: None,
            mode,
            warned: HashSet::new(),
            seen: BTreeSet::new(),
            console_open,
            console_seen: false,
            bypass: Rc::new(Cell::new(0)),
            local_profile: false,
            for_tests: false,
            scratch: None,
        }
    }

    /// Per-package grants: each dependency's code is checked against its own grant (lexical attribution).
    pub fn with_packages(grants: PackageGrants, mode: CapMode) -> Option<CapGate> {
        let app = grants.app.clone()?;
        let mut g = CapGate::new(app, mode);
        if grants.enforce_deps {
            g.deps = grants.deps.clone();
            g.default_dep = Some(grants.default_dep.clone());
        }
        Some(g)
    }

    fn grant_for(&self, package: Option<&str>) -> &Grant {
        match (package, &self.default_dep) {
            (Some(p), Some(default)) => self.deps.get(p).unwrap_or(default),
            _ => &self.grant,
        }
    }
}

/// The project directory of a run: the nearest `wj.toml` at or above the entry file, else the entry's directory (canonical).
pub fn project_root(entry: &Path) -> PathBuf {
    let root = manifest_dir(entry).or_else(|| entry.parent().map(Path::to_path_buf)).unwrap_or_default();
    let root = if root.as_os_str().is_empty() { std::env::current_dir().unwrap_or_default() } else { root };
    std::fs::canonicalize(&root).unwrap_or(root)
}

/// The directory of the nearest `wj.toml` at or above `start`.
fn manifest_dir(start: &Path) -> Option<PathBuf> {
    let mut cur = if start.is_dir() { Some(start) } else { start.parent() };
    while let Some(d) = cur {
        if d.join("wj.toml").is_file() {
            return Some(d.to_path_buf());
        }
        cur = d.parent();
    }
    None
}

/// What a run of `entry` may do:
/// * `--sandbox` / `--allow` / a `[capabilities]` table: exactly that grant, enforced (dependencies get their own
///   grants from `[capabilities.dependencies.NAME]` and `.wj-capabilities.lock`);
/// * otherwise the local profile (project directory + `time`/`random`/`console`) in [`LOCAL_PROFILE_MODE`]
///   (`--caps enforce|warn|off` / `WJ_CAPS` override it).
pub fn gate_for_run(entry: &Path, sandbox: bool, allow: &[String], allow_network: bool, caps_mode: &str) -> Result<Option<CapGate>, String> {
    if caps_mode == "off" && !sandbox && allow.is_empty() {
        return Ok(None);
    }
    let dir = manifest_dir(entry);
    let root = dir.clone().unwrap_or_else(|| entry.parent().map(Path::to_path_buf).unwrap_or_default());
    let root = if root.as_os_str().is_empty() { std::env::current_dir().unwrap_or_default() } else { root };
    let packages = match &dir {
        Some(_) if sandbox => None,
        Some(d) => {
            let text = std::fs::read_to_string(d.join("wj.toml")).map_err(|e| format!("cannot read wj.toml: {e}"))?;
            let lock = CapLock::load(d)?;
            let g = PackageGrants::from_manifest_text(&text, d, lock.as_ref())?;
            g.app.is_some().then_some(g)
        }
        None => None,
    };
    let explicit = sandbox || packages.is_some() || !allow.is_empty() || allow_network;
    let local_profile = packages.is_none() && !sandbox;
    let mut grants = packages.unwrap_or_else(|| PackageGrants {
        app: Some(if sandbox { Grant::sandbox(&root) } else { Grant::local_profile(&root) }),
        deps: BTreeMap::new(),
        default_dep: Grant::sandbox(&root),
        enforce_deps: false,
    });
    if let Some(app) = grants.app.as_mut() {
        for a in allow {
            for spec in expand_allow_temp(a) {
                app.allow_flag(&spec)?;
            }
        }
        if allow_network {
            app.allow_flag("net.connect=*")?;
            app.allow_flag("net.listen=*")?;
        }
    }
    // an explicit grant is always enforced; the local profile follows the flag, then the release default
    let mode = match caps_mode {
        _ if explicit => CapMode::Enforce,
        "enforce" => CapMode::Enforce,
        "warn" => CapMode::Warn,
        _ => LOCAL_PROFILE_MODE,
    };
    let local_profile = local_profile && allow.is_empty() && !allow_network;
    Ok(CapGate::with_packages(grants, mode).map(|mut g| {
        g.local_profile = local_profile;
        g
    }))
}

/// `--allow KIND=$TMP/..` names the system temp directory the way a `[capabilities]` table does
/// ([`expand_temp`](crate::ir::effect_facts::manifest::expand_temp)), so one spelling grants scratch space on every OS
/// (`/tmp` is not the temp directory on macOS, and on Windows it is a folder at the root of the current drive).
fn expand_allow_temp(spec: &str) -> Vec<String> {
    match spec.split_once('=') {
        Some((kind, pat)) => crate::ir::effect_facts::manifest::expand_temp(pat.trim()).into_iter().map(|p| format!("{kind}={p}")).collect(),
        None => vec![spec.to_string()],
    }
}

/// A fresh private directory under the system temp directory, removed when the guard is dropped.
pub struct Scratch(PathBuf);

/// The system temporary directory as the interpreter reports it: the virtual `/tmp` on wasm32, where
/// `std::env::temp_dir` panics (the runtime's `env::temp_dir` and `std/env/mod.wj` declare the same `/tmp`, so the
/// playground and the compiled path agree). `native` is only called off wasm32.
pub(crate) fn temp_dir_on(wasm32: bool, native: impl FnOnce() -> PathBuf) -> PathBuf {
    if wasm32 {
        PathBuf::from("/tmp")
    } else {
        native()
    }
}

/// [`temp_dir_on`] for the target this interpreter was built for.
pub(crate) fn system_temp_dir() -> PathBuf {
    temp_dir_on(cfg!(target_arch = "wasm32"), std::env::temp_dir)
}

impl Scratch {
    pub fn new() -> Option<Scratch> {
        // `create_dir` fails when the name exists, so a clash retries with another name; no shared counter needed
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
        let dir = (0..32u32)
            .map(|i| {
                system_temp_dir().join(format!(
                    "wj-scratch-{}-{:x}",
                    std::process::id(),
                    nanos.wrapping_add(i.wrapping_mul(7919))
                ))
            })
            .find(|d| std::fs::create_dir(d).is_ok())?;
        crate::platform::restrict_dir_to_owner(&dir);
        // the canonical form: grants compare canonical paths (macOS /var is /private/var)
        Some(Scratch(std::fs::canonicalize(&dir).unwrap_or(dir)))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Interpreter {
    /// The effects the run used so far, by name (`fs.read`, `mcp.github.list_issues`), for `--result-json` and code mode.
    pub fn effects_used(&self) -> Vec<String> {
        self.caps.as_ref().map(|g| g.seen.iter().map(|k| k.name()).collect()).unwrap_or_default()
    }

    pub fn set_caps(&mut self, gate: Option<CapGate>) {
        self.caps = gate;
    }

    /// The private scratch directory of this run, if it has one (`env::temp_dir()`).
    pub(crate) fn scratch_dir(&self) -> Option<PathBuf> {
        self.caps.as_ref().and_then(|g| g.scratch.clone())
    }

    /// Effect kinds exercised so far (empty without a gate).
    pub fn caps_seen(&self) -> Vec<EffectKind> {
        let Some(g) = self.caps.as_ref() else { return Vec::new() };
        let mut v: Vec<EffectKind> = g.seen.iter().cloned().collect();
        if g.console_seen && !g.seen.contains(&EffectKind::Console) {
            v.push(EffectKind::Console);
        }
        v
    }

    /// True when the grant lets the program talk to the network (the http port must then be live).
    pub fn caps_grant_network(&self) -> bool {
        let has = |g: &Grant| g.scope(&EffectKind::NetConnect).is_some() || g.scope(&EffectKind::NetListen).is_some();
        self.caps.as_ref().is_some_and(|g| has(&g.grant) || g.deps.values().any(has))
    }

    /// The dependency crate whose code is running, if any: the child of the root module that contains the
    /// current module (closures are attributed to where they are written, since a closure keeps its module).
    fn cap_package(&self) -> Option<String> {
        if self.dep_crates.is_empty() {
            return None;
        }
        let mut m = self.scope.module;
        while let Some(parent) = self.modules[m].parent {
            if parent == 0 {
                let name = &self.modules[m].name;
                return self.dep_crates.iter().find(|c| *c == name).cloned();
            }
            m = parent;
        }
        None
    }

    /// Mint the grant behind a capability value: the running package's scope for `kind`, optionally narrowed.
    /// Without a gate (library use) everything is available.
    pub(crate) fn cap_mint(&mut self, kind: &EffectKind, patterns: Option<&[String]>) -> Result<Grant, crate::ir::effect_facts::Denial> {
        let package = self.cap_package();
        let base = match self.caps.as_ref() {
            Some(g) => g.grant_for(package.as_deref()).clone(),
            None => Grant::unrestricted(&std::env::current_dir().unwrap_or_default()),
        };
        base.derive_scope(kind, patterns)
    }

    /// Run `f` with the ambient gate bypassed: a capability value already checked the operation against its own scope.
    /// The gate comes back when `f` returns or unwinds.
    pub(crate) fn cap_bypass<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        struct Restore(Rc<Cell<u32>>);
        impl Drop for Restore {
            fn drop(&mut self) {
                self.0.set(self.0.get() - 1);
            }
        }
        let _restore = self.caps.as_ref().map(|g| {
            g.bypass.set(g.bypass.get() + 1);
            Restore(Rc::clone(&g.bypass))
        });
        f(self)
    }

    /// Gate a call into a host-bridge `extern fn` (effect `ffi`, resource = the function name).
    pub(crate) fn cap_gate_ffi(&mut self, name: &str) -> R<()> {
        self.cap_decide(&EffectKind::Ffi, Some(name))
    }

    /// Gate console output (`print`, `println`, `eprint`, `eprintln`). Free when `console` is open.
    pub(crate) fn cap_gate_console(&mut self) -> R<()> {
        match self.caps.as_mut() {
            None => Ok(()),
            Some(g) if g.console_open => {
                g.console_seen = true;
                Ok(())
            }
            Some(_) => self.cap_decide(&EffectKind::Console, None),
        }
    }

    /// Gate one builtin call. Cheap for non-sinks: a prefix test, no hashing.
    pub(crate) fn cap_gate(&mut self, path: &str, args: &[Value]) -> R<()> {
        if !sinks::may_be_sink(path) {
            return Ok(());
        }
        if path.ends_with("mcp::call") {
            // the tool is the effect: `mcp.<server>.<tool>`; a name computed by the program is not a literal and matches no grant that lists tools
            self.limit_call()?;
            let name = |i: usize| match args.get(i) {
                Some(Value::Str(s)) => Some((**s).clone()),
                _ => None,
            };
            let kind = EffectKind::User(sinks::mcp_effect_name(name(0).as_deref(), name(1).as_deref()));
            return self.cap_decide(&kind, None);
        }
        let Some(uses) = sinks::lookup(path) else { return Ok(()) };
        if self.limits.is_some() && uses.iter().any(|u| u.effect != EffectKind::Console) {
            self.limit_call()?;
        }
        // Fd-verified file calls decide on the descriptor they open (`cap_open_read`, `Grant::open_write`). Under a
        // simulating or replaying port nothing is opened, so they are decided by name here like every other sink.
        let opens_live = self.port_kind().is_none_or(|k| k == super::effect_port::Kind::Record);
        for u in uses {
            let resource: Option<String> = match u.res {
                // minting a capability value: `cap_mint` checks it (against the minting package's scope)
                Res::Scope | Res::ScopeOptional => {
                    if let Some(g) = self.caps.as_mut() {
                        g.seen.insert(u.effect.clone());
                    }
                    continue;
                }
                Res::None => None,
                Res::Fixed(s) => Some(s.to_string()),
                Res::Arg(n) => Some(arg_text(args.get(n))),
                Res::CmdArg(n) => Some(crate::ir::effect_facts::scope_match::parse_command(&arg_text(args.get(n))).0),
            };
            // the file reads that open the path themselves decide on the open file (`cap_open_read`), not on the name
            if opens_live && u.effect == EffectKind::FsRead && sinks::FD_VERIFIED_READS.contains(&sinks::canonical(path).as_str()) {
                if let Some(g) = self.caps.as_mut() {
                    g.seen.insert(EffectKind::FsRead);
                }
                continue;
            }
            if opens_live && u.effect == EffectKind::FsWrite && sinks::FD_VERIFIED_WRITES.contains(&sinks::canonical(path).as_str()) {
                if let Some(g) = self.caps.as_mut() {
                    g.seen.insert(EffectKind::FsWrite);
                }
                continue;
            }
            self.cap_decide(&u.effect, resource.as_deref())?;
        }
        Ok(())
    }

    /// Check one effect use against the grant of the running package; stop (enforce) or warn once (local profile).
    pub(crate) fn cap_decide(&mut self, effect: &EffectKind, resource: Option<&str>) -> R<()> {
        if self.caps.is_none() {
            return Ok(());
        }
        let package = self.cap_package();
        // a mocked http port (--mock-http) never touches the network, so the default profile lets it through
        let mocked_net = matches!(effect, EffectKind::NetConnect | EffectKind::NetListen) && matches!(self.http, super::builtins::std_http::HttpMode::Mock(_));
        let Some(gate) = self.caps.as_mut() else { return Ok(()) };
        if !gate.seen.contains(effect) {
            gate.seen.insert(effect.clone());
        }
        if gate.bypass.get() > 0 {
            return Ok(());
        }
        // only in the default local profile: an explicit grant (a [capabilities] table, --allow) keeps governing mocked calls too
        if mocked_net && gate.local_profile {
            return Ok(());
        }
        if let Err(d) = gate.grant_for(package.as_deref()).check(effect, resource) {
            return self.cap_denied(d, package);
        }
        Ok(())
    }

    /// A denial from the grant: stop (enforce) or warn once (the local profile / warn mode).
    fn cap_denied(&mut self, d: crate::ir::effect_facts::Denial, package: Option<String>) -> R<()> {
        let Some(gate) = self.caps.as_mut() else { return Ok(()) };
            let who = package.as_deref().map(|p| format!(" (dependency `{p}`)")).unwrap_or_default();
            let text = if gate.local_profile && gate.for_tests {
                format!(
                    "capability denied: {}{who}\n  = why: this project has no [capabilities] in wj.toml, so this session may use files inside the project directory, its private scratch directory (`env::temp_dir()`), time, random and console, and nothing else\n  = to allow it, put this in wj.toml:\n        [capabilities]\n        fs.read = [\"./**\"]\n        fs.write = [\"./**\"]\n        {}",
                    d.subject(),
                    d.entry()
                )
            } else if gate.local_profile {
                format!(
                    "capability denied: {}{who}\n  = why: this project has no [capabilities] in wj.toml, so `wj run` allows files inside the project directory (plus time, random and console) and nothing else\n  = to allow just this once: run with `--allow {}`\n  = to allow it for good, put this in wj.toml:\n        [capabilities]\n        fs.read = [\"./**\"]\n        fs.write = [\"./**\"]\n        {}\n  = to keep the old behavior while you migrate: WJ_CAPS=warn (or WJ_CAPS=off)",
                    d.subject(),
                    d.flag(),
                    d.entry()
                )
            } else {
                format!("capability denied: {}{who}\n  = grant in force: {}\n  = to allow: {}", d.subject(), d.grant, d.fix)
            };
            match gate.mode {
                CapMode::Enforce => return Err(RuntimeError::new(ErrorKind::CapabilityDenied, text).into()),
                CapMode::Warn => {
                    if gate.warned.insert(d.subject()) {
                        eprintln!(
                            "warning[WJ0040]: {} is outside this project's capabilities (running anyway because capability enforcement is set to warn)\n  = to allow: {}",
                            d.subject(),
                            d.fix
                        );
                    }
                }
            }
        Ok(())
    }

    /// Open a file for writing under the gate, deciding on its parent directory's descriptor (see `Grant::open_write`).
    pub(crate) fn cap_open_write(&mut self, path: &str, append: bool) -> R<WriteOpen> {
        self.cap_checked_write(|g| g.open_write(path, append).map(|o| o.map(WriteOpen::File)))
    }

    /// `mkdir`, `unlink`, `rmdir` of one name under the gate (see `Grant::entry_op`); `Done` carries the operation's own result.
    pub(crate) fn cap_entry_op(&mut self, path: &str, op: crate::ir::effect_facts::grant::EntryOp) -> R<WriteOpen> {
        self.cap_checked_write(|g| g.entry_op(path, op).map(|o| o.map(|()| WriteOpen::Done)))
    }

    /// `rename` decided on both parent directories (see `Grant::rename_op`).
    pub(crate) fn cap_rename(&mut self, from: &str, to: &str) -> R<WriteOpen> {
        self.cap_checked_write(|g| g.rename_op(from, to).map(|o| o.map(|()| WriteOpen::Done)))
    }

    /// `copy` between two checked handles (see `Grant::copy_op`).
    pub(crate) fn cap_copy(&mut self, from: &str, to: &str) -> R<WriteOpen> {
        self.cap_checked_write(|g| g.copy_op(from, to).map(|o| o.map(WriteOpen::Copied)))
    }

    /// `create_dir_all` / `remove_dir_all` decided descriptor by descriptor (see `Grant::dir_all_op`).
    pub(crate) fn cap_dir_all(&mut self, path: &str, op: crate::ir::effect_facts::grant::DirAllOp) -> R<WriteOpen> {
        self.cap_checked_write(|g| g.dir_all_op(path, op).map(|o| o.map(|()| WriteOpen::Done)))
    }

    fn cap_checked_write(&mut self, run: impl FnOnce(&Grant) -> Result<Option<WriteOpen>, crate::ir::effect_facts::grant::OpenError>) -> R<WriteOpen> {
        use crate::ir::effect_facts::grant::OpenError;
        if self.caps.is_none() {
            return Ok(WriteOpen::ByName);
        }
        let package = self.cap_package();
        let Some(gate) = self.caps.as_mut() else { return Ok(WriteOpen::ByName) };
        if !gate.seen.contains(&EffectKind::FsWrite) {
            gate.seen.insert(EffectKind::FsWrite);
        }
        if gate.bypass.get() > 0 {
            return Ok(WriteOpen::ByName);
        }
        match run(gate.grant_for(package.as_deref())) {
            Ok(Some(w)) => Ok(w),
            Ok(None) => Ok(WriteOpen::ByName),
            Err(OpenError::Io(e)) => Ok(WriteOpen::Failed(e)),
            Err(OpenError::Denied(d)) => {
                self.cap_denied(d, package)?;
                Ok(WriteOpen::ByName)
            }
        }
    }

    /// Open a file for reading under the gate and decide on the path of the open file, not on the name (a name can be re-pointed
    /// between a check and an open, an open file cannot). `Some(file)` is the checked handle: read from it. `None` means no gate
    /// applies or the name could not be opened (after the name was allowed): the caller reads by name and gets its own I/O error.
    pub(crate) fn cap_open_read(&mut self, path: &str) -> R<Option<std::fs::File>> {
        if self.caps.is_none() {
            return Ok(None);
        }
        let package = self.cap_package();
        let Some(gate) = self.caps.as_mut() else { return Ok(None) };
        if !gate.seen.contains(&EffectKind::FsRead) {
            gate.seen.insert(EffectKind::FsRead);
        }
        if gate.bypass.get() > 0 {
            return Ok(None);
        }
        match gate.grant_for(package.as_deref()).open_read(path) {
            Ok(f) => Ok(Some(f)),
            Err(crate::ir::effect_facts::grant::OpenError::Io(_)) => Ok(None),
            Err(crate::ir::effect_facts::grant::OpenError::Denied(d)) => {
                self.cap_denied(d, package)?;
                Ok(None)
            }
        }
    }
}

fn arg_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::Str(s)) => (**s).clone(),
        // anything that is not a plain string (a Path object, a computed value) is checked by its display form
        Some(other) => other.type_name().to_string(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    /// wasm32 reports the virtual `/tmp` and never asks the host (`std::env::temp_dir` panics there): the closure
    /// panics, so a call through it fails the test. Off wasm32 the host's answer is used as is.
    #[test]
    fn temp_dir_on_wasm32_is_the_virtual_tmp_and_never_asks_the_host() {
        assert_eq!(
            temp_dir_on(true, || panic!("std::env::temp_dir panics on wasm32")),
            PathBuf::from("/tmp")
        );
        assert_eq!(
            temp_dir_on(false, || PathBuf::from("/host/tmp")),
            PathBuf::from("/host/tmp")
        );
        assert_eq!(
            system_temp_dir(),
            std::env::temp_dir(),
            "this test target is not wasm32"
        );
    }

    use super::*;
    use crate::interpreter::builtins::Registry;

    /// Independent oracle: the module prefix of a builtin decides whether it needs a classification,
    /// so a new `fs::`/`env::`/`http::`... builtin cannot bypass the gate by being left out of the sink table.
    #[test]
    fn interpreter_sinks_are_classified() {
        let mut unclassified = Vec::new();
        for p in Registry::standard().function_paths() {
            let module = p.split("::").next().unwrap_or(p);
            if sinks::AUTHORITY_MODULES.contains(&module) && sinks::lookup(p).is_none() && !sinks::is_not_sink(p) {
                unclassified.push(p);
            }
        }
        assert!(unclassified.is_empty(), "builtins of authority modules with no sink row and not in NOT_SINKS: {unclassified:?}");
    }

    #[test]
    fn every_sink_row_names_a_registered_builtin_or_an_intrinsic() {
        let reg = Registry::standard();
        let paths: std::collections::HashSet<_> = reg.function_paths().into_iter().collect();
        let intrinsics = ["print", "println", "eprint", "eprintln"];
        let stale: Vec<_> = sinks::all_paths().filter(|p| !paths.contains(p) && !intrinsics.contains(p)).collect();
        assert!(stale.is_empty(), "sink rows with no interpreter builtin (renamed or removed?): {stale:?}");
    }

    /// Owner decision (2026-10-19): the local profile is enforced by default; warn and off are explicit opt-outs.
    #[test]
    fn local_profile_is_enforced_by_default() {
        assert_eq!(LOCAL_PROFILE_MODE, CapMode::Enforce);
        let dir = std::env::temp_dir().join(format!("wj_caps_default_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("m.wj");
        std::fs::write(&entry, "fn main() {}\n").unwrap();
        let default = gate_for_run(&entry, false, &[], false, "").unwrap().expect("a gate by default");
        assert_eq!(default.mode, CapMode::Enforce);
        assert_eq!(gate_for_run(&entry, false, &[], false, "warn").unwrap().unwrap().mode, CapMode::Warn);
        assert!(gate_for_run(&entry, false, &[], false, "off").unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `--allow fs.write=$TMP/**` grants the system temp directory by its named and resolved forms, as the
    /// `[capabilities]` table does, so a program that keeps scratch files in `env::temp_dir()` runs on every OS
    /// (`/tmp` is not that directory on macOS, and on Windows it names a folder at the root of the drive).
    #[test]
    fn allow_flag_temp_token_grants_the_system_temp_directory() {
        let dir = std::env::temp_dir().join(format!("wj_caps_allow_tmp_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("m.wj");
        std::fs::write(&entry, "fn main() {}\n").unwrap();
        let g = gate_for_run(&entry, false, &["fs.write=$TMP/**".to_string()], false, "").unwrap().expect("an explicit grant");
        let named = std::env::temp_dir().join("wj-allow-probe").join("a.txt");
        assert!(g.grant.check(&EffectKind::FsWrite, Some(&named.to_string_lossy())).is_ok(), "{}", named.display());
        let resolved = std::fs::canonicalize(std::env::temp_dir()).unwrap().join("b.txt");
        assert!(g.grant.check(&EffectKind::FsWrite, Some(&resolved.to_string_lossy())).is_ok(), "{}", resolved.display());
        assert!(g.grant.check(&EffectKind::FsWrite, Some("/etc/wj-allow-probe")).is_err(), "only the temp directory");
        assert_eq!(expand_allow_temp("net.connect=api.example.com"), vec!["net.connect=api.example.com".to_string()]);
        assert_eq!(expand_allow_temp("fs.read=$TMPDIR/x"), vec!["fs.read=$TMPDIR/x".to_string()], "only the token itself expands");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn gate(manifest: &str) -> CapGate {
        let g = crate::ir::effect_facts::grant_from_manifest_text(manifest, &std::env::current_dir().unwrap()).unwrap().unwrap();
        CapGate::new(g, CapMode::Enforce)
    }

    /// `cap_gate_ffi` is the only guard in front of host-bridge externs: a grant for one name must not cover another.
    #[test]
    fn ffi_calls_need_a_grant_by_name() {
        let mut it = Interpreter::new_capturing();
        it.set_caps(Some(gate("[capabilities]\nffi = [\"native_open\"]\n")));
        assert!(it.cap_gate_ffi("native_open").is_ok());
        let text = format!("{:?}", it.cap_gate_ffi("native_exec").unwrap_err());
        assert!(text.contains("capability denied: ffi(native_exec)"), "{text}");
        assert!(text.contains("add `ffi = [\\\"native_exec\\\"]` under [capabilities]"), "the fix line names the exact ffi entry: {text}");
        let mut none = Interpreter::new_capturing();
        none.set_caps(Some(gate("[capabilities]\n")));
        assert!(none.cap_gate_ffi("native_open").is_err(), "no ffi grant: denied");
        let mut open = Interpreter::new_capturing();
        open.set_caps(Some(gate("[capabilities]\nffi = true\n")));
        assert!(open.cap_gate_ffi("anything").is_ok());
    }

    #[test]
    fn console_gate_is_free_when_open_and_denies_when_revoked() {
        let mut it = Interpreter::new_capturing();
        it.set_caps(Some(gate("[capabilities]\n")));
        assert!(it.cap_gate_console().is_ok());
        assert!(it.caps_seen().contains(&EffectKind::Console), "printing is recorded for the soundness gate");
        let mut sandbox = Interpreter::new_capturing();
        sandbox.set_caps(Some(gate("[capabilities]\ndeny = [\"console\"]\n")));
        assert!(sandbox.cap_gate_console().is_err());
    }
}
