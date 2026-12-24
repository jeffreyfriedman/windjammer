//! Identity-based name resolution (shadow mode). See `MODULE.md`.

mod collect;
mod def;
mod lookup;
mod meanings;
mod paths;
mod prelude;
mod reexports;
mod res;
mod uses;
mod visibility;
mod walk;

pub use collect::{Collected, ModuleScope};
pub use uses::{expand_use, same_crate_callee_key, Binding, UseDecl};
pub use def::{Def, DefId, DefKind, DefTable};
pub use lookup::{Found, Ns};
pub use meanings::{Meanings, Outside};
pub use prelude::is_prelude_type;
pub use reexports::{implicit_reexports, relative_path, ImplicitReexport};
pub use visibility::{noun, private_uses, pub_declaration, PrivateUse, PrivateUseKind};
pub use res::{
    ambiguous_extension_message, AmbiguousMethod, CallKind, CallResolution, Diagnostic,
    DiagnosticKind, ExprKey, ExtensionCall, ExtensionCallKind, FnRef, OpenTraitCall, Reason, Res,
    ResolveReport,
};

use crate::parser::ast::core::Program;
use std::path::{Path, PathBuf};

/// One parsed source file placed in the module tree.
pub struct ParsedFile<'a> {
    /// Module path of this file from the program root (`[]` for the root file).
    pub module_path: Vec<String>,
    pub file: PathBuf,
    pub program: &'a Program<'a>,
}

impl<'a> ParsedFile<'a> {
    pub fn new(module_path: Vec<String>, file: PathBuf, program: &'a Program<'a>) -> Self {
        Self {
            module_path,
            file,
            program,
        }
    }
}

/// Derive a module path from a file path relative to the source root:
/// `a/b.wj` -> `[a, b]`, `a/mod.wj` -> `[a]`, root `main.wj`/`lib.wj`/`mod.wj` -> `[]`.
pub fn module_path_from_file(root: &Path, file: &Path) -> Vec<String> {
    let rel = file.strip_prefix(root).unwrap_or(file).with_extension("");
    let mut parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    let last_is_root_name = parts
        .last()
        .is_some_and(|l| l == "mod" || l == "main" || l == "lib");
    if parts.last().is_some_and(|l| l == "mod") || (parts.len() == 1 && last_is_root_name) {
        parts.pop();
    }
    parts
}

/// The resolver's complete output.
pub struct ResolvedProgram<'a> {
    pub collected: Collected<'a>,
    pub calls: Vec<CallResolution>,
    /// Functions named as values (see [`FnRef`]).
    pub fn_refs: Vec<FnRef>,
    /// Method calls that two traits in scope both answer (E0034).
    pub ambiguous_methods: Vec<AmbiguousMethod>,
    /// Method calls whose receiver type only the running program knows while two traits in scope declare the method.
    pub open_trait_calls: Vec<OpenTraitCall>,
    /// Method calls on a type another package adds methods to, that the extension rule refuses ([`ExtensionCall`]).
    pub extension_calls: Vec<ExtensionCall>,
    pub report: ResolveReport,
}

impl<'a> ResolvedProgram<'a> {
    pub fn defs(&self) -> &DefTable {
        &self.collected.defs
    }

    /// Callee expression identity -> definition path (`a::take`, `Counter::new`) for every free or path
    /// call that names exactly one function of the program. The Rust backend keys signatures by it (C3).
    pub fn callee_def_paths(&self) -> std::collections::HashMap<usize, String> {
        let defs = &self.collected.defs;
        self.calls
            .iter()
            .filter(|c| matches!(c.kind, CallKind::Free | CallKind::Path))
            .filter_map(|c| match c.res {
                Res::Def(id) => Some((c.callee_key.0, defs.get(id))),
                _ => None,
            })
            .filter(|(_, d)| matches!(d.kind, DefKind::Fn | DefKind::ExternFn | DefKind::AssocFn { .. }))
            .filter(|(_, d)| !d.path.starts_with('<'))
            .map(|(k, d)| (k, d.path.clone()))
            .collect()
    }

    /// Calls whose enclosing function has the given full path.
    pub fn calls_in(&self, fn_path: &str) -> Vec<&CallResolution> {
        let ids = self.collected.defs.find_path(fn_path);
        self.calls
            .iter()
            .filter(|c| c.enclosing.is_some_and(|e| ids.contains(&e)))
            .collect()
    }
}

/// The scopes of a multi-file program without walking any body: every module's items and imports (`use`, aliases, globs,
/// `pub use` re-exports), for a check that resolves paths through them (`check::std_calls`). Pure: no IO, no global state.
pub fn collect_scopes<'a>(files: &[ParsedFile<'a>]) -> Collected<'a> {
    let mut collected = collect::collect(files);
    collected.link_impls();
    collected
}

/// Resolve every call in a multi-file program. Pure: no IO, no global state.
pub fn resolve_program<'a>(files: &[ParsedFile<'a>]) -> ResolvedProgram<'a> {
    resolve_program_with_crates(files, &[])
}

/// Like [`resolve_program`], with dependency crates mounted at `crate_names` (single-segment module paths):
/// inside such a crate `crate::` names its own root.
pub fn resolve_program_with_crates<'a>(files: &[ParsedFile<'a>], crate_names: &[String]) -> ResolvedProgram<'a> {
    resolve_program_named(files, crate_names, None)
}

/// [`resolve_program_with_crates`] for a program that may name itself by its library name (`own_name`).
pub fn resolve_program_named<'a>(files: &[ParsedFile<'a>], crate_names: &[String], own_name: Option<&str>) -> ResolvedProgram<'a> {
    resolve_program_script(files, crate_names, own_name, false)
}

/// [`resolve_program_named`], with `script_root` set when the program is one script mounted as the root module
/// (see [`Collected::script_root`]).
pub fn resolve_program_script<'a>(files: &[ParsedFile<'a>], crate_names: &[String], own_name: Option<&str>, script_root: bool) -> ResolvedProgram<'a> {
    let mut collected = collect::collect(files);
    collected.script_root = script_root;
    collected.own_name = own_name.filter(|n| !crate_names.iter().any(|c| c == n)).map(str::to_string);
    for name in crate_names {
        let root = collected.module_for_path(std::slice::from_ref(name));
        collected.crate_roots.insert(root);
    }
    collected.link_impls();
    check_imports(&mut collected);
    let walk::Walked {
        calls,
        fn_refs,
        ambiguous_methods,
        open_trait_calls,
        extension_calls,
    } = walk::resolve_bodies(&collected);
    let report = ResolveReport::from_calls(&calls, std::mem::take(&mut collected.diagnostics));
    ResolvedProgram {
        collected,
        calls,
        fn_refs,
        ambiguous_methods,
        open_trait_calls,
        extension_calls,
        report,
    }
}

/// Emit a `BadImport` diagnostic for imports that start inside the program but dead-end.
fn check_imports(c: &mut Collected<'_>) {
    let mut diags = Vec::new();
    for (module, scope) in &c.modules {
        for u in &scope.uses {
            if !import_is_bad(c, *module, u) {
                continue;
            }
            let mut message = format!("unresolved import `{}`", u.segments.join("::"));
            // an import that names nothing because it resolves only through its own cycle says so, with the cycle
            if let uses::Binding::Named(name) = &u.binding {
                // the import's own key is answered (and its cycle filed) even when nothing else asked for the name
                let _ = c.lookup(*module, name, lookup::Ns::Type);
                let _ = c.lookup(*module, name, lookup::Ns::Value);
                if let Some(cycle) = c.import_cycle(*module, name) {
                    let label = |m: &DefId| match c.defs.get(*m).path.as_str() {
                        "" => "crate".to_string(),
                        path => path.to_string(),
                    };
                    let home = match c.defs.get(*module).path.as_str() {
                        "" => "crate".to_string(),
                        path => format!("crate::{path}"),
                    };
                    let steps: Vec<String> = cycle.iter().map(label).collect();
                    message = format!(
                        "{message}: import `{name}` in {home} resolves only through itself ({})",
                        steps.join(" → ")
                    );
                }
            }
            diags.push(Diagnostic {
                kind: DiagnosticKind::BadImport,
                message,
                location: u.location.clone(),
            });
        }
    }
    c.diagnostics.extend(diags);
}

fn import_is_bad(c: &Collected<'_>, module: DefId, u: &uses::UseDecl) -> bool {
    c.resolve_type_path(module, &u.segments).is_empty()
        && c.lookup_path_value(module, &u.segments).is_empty()
}
