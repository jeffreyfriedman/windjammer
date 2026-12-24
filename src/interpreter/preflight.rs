//! Load-time detection of features the interpreter does not run (the `Unsupported` entries of
//! `features.rs`), so `wj run` can choose the compiled path *before* the program has any effect.
//!
//! Each check is exact for its feature: keywords come from the compiler's lexer, call targets from the
//! shared resolver. Every error names the registry id, and `tests/interpreter_features_test.rs` asserts
//! that each `Unsupported` probe is caught here (at load), while no `Supported` probe is.

use super::error::{ErrorKind, RuntimeError, Span};
use super::project::LoadedFile;
use crate::resolve::{DefKind, Reason, Res, ResolvedProgram};

/// Prefix of every preflight message; the runner keys the compiled fallback on [`is_preflight`].
pub const TAG: &str = "not interpreted yet";

pub fn is_preflight(e: &RuntimeError) -> bool {
    e.kind == ErrorKind::Unsupported && e.message.starts_with(TAG)
}

pub(crate) fn err(id: &str, what: String, file: &std::path::Path, line: usize, column: usize) -> RuntimeError {
    let mut e = RuntimeError::new(ErrorKind::Unsupported, format!("{}: {} [{}]", TAG, what, id));
    e.span = Some(Span { file: file.to_string_lossy().to_string(), line, column });
    e
}

/// The one refusal for an `extern fn` nothing serves. The load preflight records it (with the first call site's span) for the
/// up-front warning; the call raises it (`call.rs`, the call's own span is added by `annotate`). One id, one message.
pub(crate) fn unserved_extern(name: &str, span: Option<Span>) -> RuntimeError {
    let mut e = RuntimeError::new(
        ErrorKind::Unsupported,
        format!("{}: call to `extern fn {}` (no host bridge provides it and the C library cannot serve its signature) [ffi.extern_fn]", TAG, name),
    );
    e.span = span;
    e
}

/// First registry-unsupported feature used by the program, if any.
/// `crate_fn`: does the crate host serve this `crate::function` path (ADR-0031).
/// `std_fn`: does the interpreter implement this `std::module::function` path.
/// `deferred`: an unserved `extern fn` is recorded there (once per extern, at its first call site) instead of refusing the
/// program. It feeds only the up-front warning (`runner::warn_unbridged_externs`): the trap is decided at the call itself
/// (`call.rs`), by the same predicate (`Interpreter::extern_served`), so every route to the call reaches it.
pub fn check(
    _files: &[LoadedFile],
    resolved: &ResolvedProgram<'static>,
    rust_crates: &[String],
    crate_fn: &dyn Fn(&str) -> bool,
    bridged: &dyn Fn(&str) -> bool,
    std_fn: &dyn Fn(&str) -> bool,
    deferred: &mut Vec<(String, RuntimeError)>,
) -> Result<(), RuntimeError> {
    for call in &resolved.calls {
        let loc = call.location.as_ref();
        let at = |id: &str, what: String| {
            let (file, line, col) = loc.map(|l| (l.file.clone(), l.line, l.column)).unwrap_or_default();
            err(id, what, &file, line, col)
        };
        match &call.res {
            Res::Def(d) if resolved.collected.defs.get(*d).kind == DefKind::ExternFn => {
                let name = &resolved.collected.defs.get(*d).name;
                if !bridged(name) {
                    if !deferred.iter().any(|(n, _)| n == name) {
                        let (file, line, col) = loc.map(|l| (l.file.clone(), l.line, l.column)).unwrap_or_default();
                        let span = Span { file: file.to_string_lossy().to_string(), line, column: col };
                        deferred.push((name.clone(), unserved_extern(name, Some(span))));
                    }
                }
            }
            Res::Unresolved(Reason::External(path)) => {
                // `use std::http::*` makes every bare name look external; intrinsics (`println`...) are not std members
                if !call.callee.contains("::") && super::intrinsics::Intrinsic::from_call_name(&call.callee).is_some() {
                    continue;
                }
                let head = path.split("::").next().unwrap_or("");
                if rust_crates.iter().any(|c| c == head) {
                    // name the call (`strsim::levenshtein`), not only the import (`strsim`): ADR-0026
                    let called = match call.callee.split_once("::") {
                        Some((_, rest)) if !path.ends_with(&format!("::{rest}")) => format!("{}::{}", path, rest),
                        _ if !call.callee.contains("::") && !path.ends_with(&format!("::{}", call.callee)) => format!("{}::{}", path, call.callee),
                        _ => path.clone(),
                    };
                    // ADR-0031: a function the crate host serves runs interpreted
                    if crate_fn(&called) {
                        continue;
                    }
                    // a name no `use` or item declares, reached only through a glob, is not shown to be the crate's:
                    // say what is missing, not that it is a call into the crate
                    if let Some((name, glob)) = only_through_glob(resolved, call, path) {
                        return Err(at(
                            "resolve.unresolved_name",
                            format!("cannot find `{name}` in this scope: no `use` or item declares it, and `use {glob}::*` is the only import that could supply it; import `{name}` explicitly"),
                        ));
                    }
                    return Err(at(
                        "deps.rust_crate",
                        format!("call into Rust crate dependency `{}` (`{}`)", head, called),
                    ));
                }
                // `std::module::function(..)` (module segment lowercase; type paths like `HashMap::new` are not
                // module functions) that the interpreter's std registry does not provide
                // The reason carries the import target (`std::http`); the rest of the written callee
                // (`http::serve_fn`) names the member.
                let full = match call.callee.split_once("::") {
                    Some((_, rest)) => format!("{}::{}", path, rest),
                    None => path.clone(),
                };
                let segs: Vec<&str> = full.split("::").collect();
                let lower = |s: &str| s.chars().next().is_some_and(|c| c.is_ascii_lowercase());
                let module_fn = segs.len() >= 3 && head == "std" && lower(segs[segs.len() - 2]) && lower(segs[segs.len() - 1]);
                if module_fn && !std_fn(&full) {
                    let id = if segs[1] == "http" { "std.http_network" } else { "std.module_fn" };
                    return Err(at(id, format!("`{}` is not implemented by the interpreter", full)));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// The first name of `call`'s callee and the glob import it came through, when no `use` or item of the call's module
/// declares that name and `path` (the external path it resolved to) is that glob's module with the name added.
fn only_through_glob(resolved: &ResolvedProgram<'static>, call: &crate::resolve::CallResolution, path: &str) -> Option<(String, String)> {
    use crate::resolve::Binding;
    let name = call.callee.split("::").next()?;
    let scope = resolved.collected.modules.get(&call.module)?;
    if scope.items.contains_key(name) || scope.uses.iter().any(|u| u.binding == Binding::Named(name.to_string())) {
        return None;
    }
    let module = path.strip_suffix(name)?.strip_suffix("::")?;
    scope.uses.iter().find(|u| u.binding == Binding::Glob && u.segments.join("::") == module).map(|u| (name.to_string(), u.segments.join("::")))
}
