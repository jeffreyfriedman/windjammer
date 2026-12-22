//! Multipass library builds: sibling modules that pass bare bindings (`f(path)` not
//! `f(path.clone())`) signal that callee formals should demote to shared/mut borrow
//! (cross-crate Vec).

use crate::analyzer::{OwnershipMode, SignatureRegistry};
use crate::parser::{FunctionDecl, Item, Program, Statement, Type};
use callee_binding_probe::{collect_bare_callees_for_binding, non_self_param};
use hint_collection::{
    apply_bare_pass_hint, bare_pass_hint_should_skip, collect_bare_pass_hints, is_copy_formal_name,
};
use owned_formal_restore::{
    registry_key_is_type_qualified_method,
    restore_owned_formals_forwarded_to_owned_callees_with_cache,
    restore_pub_owned_non_copy_api_formals_with_cache,
};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

mod callee_binding_probe;
mod field_moves;
mod hard_owned_forwarding;
mod hint_collection;
mod owned_callee_forwarding;
mod owned_formal_restore;
mod param_usage;
mod readonly_borrow_passthrough;

pub use callee_binding_probe::param_whole_binding_returned;
pub use hard_owned_forwarding::param_forwards_fields_in_call_args_only;
pub use owned_callee_forwarding::param_used_only_as_match_scrutinee;
pub use owned_formal_restore::{
    restore_owned_formals_forwarded_to_owned_callees, restore_pub_owned_non_copy_api_formals,
};

/// Memoizes `callee_arg_is_hard_owned` during a promote/restore pass (a large multi-crate project has
/// ~16k sigs; uncached body walks are pathological). Owned by the pass entry point.
pub(crate) struct HardOwnedCache {
    enabled: bool,
    memo: RefCell<HashMap<(String, usize), bool>>,
}

impl HardOwnedCache {
    /// Memoizing cache scoped to one pass.
    pub(crate) fn memoizing() -> Self {
        Self {
            enabled: true,
            memo: RefCell::new(HashMap::new()),
        }
    }

    /// Pass-through: every lookup recomputes (entry points outside a promote pass).
    pub(crate) fn uncached() -> Self {
        Self {
            enabled: false,
            memo: RefCell::new(HashMap::new()),
        }
    }

    fn get(&self, key: &(String, usize)) -> Option<bool> {
        self.memo.borrow().get(key).copied()
    }

    fn insert(&self, key: (String, usize), value: bool) {
        if self.enabled {
            self.memo.borrow_mut().insert(key, value);
        }
    }
}

/// Precomputed AST indexes for bare-pass restore (P3.585).
///
/// Without this, `restore_pub_owned_non_copy_api_formals` rescans every program
/// body for each of ~O(registry × params) slots — minutes/CPU-bound on
/// a database project `a large multi-crate project` (~1k files, ~16k sigs).
struct ProgramLookup<'a> {
    /// Free-function simple name → decl (last wins; used for body + pub checks).
    free_fns: HashMap<String, &'a FunctionDecl<'a>>,
    /// `(TypeLeaf, method)` → method decl.
    methods: HashMap<(String, String), &'a FunctionDecl<'a>>,
    /// Callee simple names that appear in a multi-callee bare-pass probe
    /// (`buf_len(buf)` + `decode_startup(buf)`).
    multi_bare_targets: HashSet<String>,
}

impl<'a> ProgramLookup<'a> {
    fn build(programs: &'a [&Program<'a>]) -> Self {
        let mut free_fns = HashMap::new();
        let mut methods = HashMap::new();
        let mut multi_bare_targets = HashSet::new();
        for program in programs {
            for item in &program.items {
                match item {
                    Item::Function { decl, .. } if decl.parent_type.is_none() => {
                        Self::note_multi_bare(decl, &mut multi_bare_targets);
                        free_fns.insert(decl.name.clone(), decl);
                    }
                    Item::Impl { block, .. } => {
                        for method in &block.functions {
                            Self::note_multi_bare(method, &mut multi_bare_targets);
                            methods.insert((block.type_name.clone(), method.name.clone()), method);
                        }
                    }
                    _ => {}
                }
            }
        }
        Self {
            free_fns,
            methods,
            multi_bare_targets,
        }
    }

    fn note_multi_bare(decl: &FunctionDecl<'_>, multi_bare_targets: &mut HashSet<String>) {
        for param in decl.parameters.iter().filter(|p| p.name != "self") {
            let mut callees = std::collections::BTreeSet::new();
            collect_bare_callees_for_binding(decl.body.as_slice(), &param.name, &mut callees);
            if callees.len() >= 2 {
                multi_bare_targets.extend(callees);
            }
        }
    }

    fn is_pub_free_fn(&self, callee_key: &str) -> bool {
        let simple = callee_key.rsplit("::").next().unwrap_or(callee_key);
        self.free_fns
            .get(simple)
            .is_some_and(|decl| decl.is_pub && decl.parent_type.is_none())
    }

    fn pub_free_fn(&self, callee_key: &str) -> Option<&'a FunctionDecl<'a>> {
        if registry_key_is_type_qualified_method(callee_key) {
            return None;
        }
        let simple = callee_key.rsplit("::").next().unwrap_or(callee_key);
        self.free_fns
            .get(simple)
            .copied()
            .filter(|decl| decl.is_pub && decl.parent_type.is_none())
    }

    /// O(1) — must not rescan programs per registry×param slot (P3.622 follow-up).
    fn declares_pub_owned_custom_formal_at(
        &self,
        callee_key: &str,
        param_idx: usize,
        copy_types: &std::collections::HashSet<String>,
    ) -> bool {
        let Some(decl) = self.pub_free_fn(callee_key) else {
            return false;
        };
        non_self_param(&decl.parameters, param_idx).is_some_and(|p| {
            matches!(&p.type_, Type::Custom(name)
                if !crate::codegen::rust::types::is_windjammer_text_type(&p.type_)
                    && !is_copy_formal_name(name, copy_types))
        })
    }

    fn function_body(
        &self,
        registry_key: &str,
        param_idx: usize,
    ) -> Option<(&'a str, &'a [&'a Statement<'a>])> {
        let simple = registry_key.rsplit("::").next().unwrap_or(registry_key);
        let decl = if registry_key_is_type_qualified_method(registry_key) {
            let parent_leaf = registry_key
                .rsplit_once("::")
                .map(|(p, _)| p.rsplit("::").next().unwrap_or(p))
                .unwrap_or(registry_key);
            self.methods
                .get(&(parent_leaf.to_string(), simple.to_string()))
                .copied()
        } else {
            self.free_fns.get(simple).copied()
        }?;
        let param = non_self_param(&decl.parameters, param_idx)?;
        Some((param.name.as_str(), decl.body.as_slice()))
    }
}

/// Scan all library programs for bare-identifier call sites and promote callee
/// `param_ownership` in the merged global registry before per-file codegen.
pub fn promote_callees_from_bare_pass_callers(
    registry: &mut SignatureRegistry,
    programs: &[&Program],
    copy_types: &std::collections::HashSet<String>,
) {
    promote_callees_from_bare_pass_callers_inner(registry, programs, copy_types);
}

fn promote_callees_from_bare_pass_callers_inner(
    registry: &mut SignatureRegistry,
    programs: &[&Program],
    copy_types: &std::collections::HashSet<String>,
) {
    let cache = HardOwnedCache::memoizing();
    let mut hints: Vec<(String, usize, OwnershipMode)> = Vec::new();
    for program in programs {
        collect_bare_pass_hints(program, programs, registry, copy_types, &mut hints);
    }
    hints.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    hints.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    for (callee_key, param_idx, mode) in hints {
        if bare_pass_hint_should_skip(
            programs,
            registry,
            &callee_key,
            param_idx,
            mode,
            copy_types,
            &cache,
        ) {
            continue;
        }
        apply_bare_pass_hint(registry, &callee_key, param_idx, mode);
    }
    restore_pub_owned_non_copy_api_formals_with_cache(registry, programs, &cache);
    // wrappers that forward bare into owned FFI/`Vec` formals must
    // stay owned — demoting to `&Vec` then bare-passing into `*_ffi(Vec)` is E0308.
    restore_owned_formals_forwarded_to_owned_callees_with_cache(registry, programs, &cache);
}

#[cfg(test)]
mod tests;
