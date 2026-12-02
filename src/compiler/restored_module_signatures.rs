//! The converged signatures of the modules an incremental build does not analyze again.
//!
//! Such a module's Rust file is already generated, so the signatures its `.wj.meta` records are the emitted facts:
//! nothing this build predicts can change them. An analyzed module has its solved IR modes published after the
//! predictions run (`value_formal_fixed_point`); a skipped module has no IR, so its recorded signatures are asserted
//! again instead, under the keys that name its own functions. Without that, the bare-pass predictions had the last
//! word on a skipped callee: they read a function body by its last name segment, so `state_model::step`'s `input` was
//! judged by the `state` formal of another module's `step` and its callers passed an owned value to a `&Input` formal.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::analyzer::{FunctionSignature, SignatureRegistry};
use crate::parser::{Item, Program};

/// The skipped modules' own signatures, keyed by identity.
pub(super) struct RestoredModuleSignatures {
    /// How many files of the build declare each bare (`step`, `State::earn`) and stem-qualified key. A key declared
    /// twice names no single function: it is never asserted.
    declared: HashMap<String, usize>,
    asserted: Vec<(String, FunctionSignature)>,
}

/// Where a skipped file's functions live.
pub(super) struct SkippedModule<'a> {
    pub(super) program: &'a Program<'a>,
    pub(super) file_stem: &'a str,
    pub(super) module_path: &'a str,
}

impl SkippedModule<'_> {
    /// Every key `name` (`step`, `State::earn`) of this module is registered under.
    fn keys(&self, name: &str) -> Vec<String> {
        let (stem, module) = (self.file_stem, self.module_path);
        let mut keys = vec![name.to_string()];
        if !stem.is_empty() && !name.starts_with(&format!("{stem}::")) {
            keys.push(format!("{stem}::{name}"));
        }
        if !module.is_empty() && !name.starts_with(&format!("{module}::")) {
            keys.push(format!("{module}::{name}"));
            keys.push(format!("crate::{module}::{name}"));
        }
        keys
    }
}

impl RestoredModuleSignatures {
    /// `files`: every file of the build with its stem.
    pub(super) fn new<'a>(files: impl Iterator<Item = (&'a Path, &'a Program<'static>)>) -> Self {
        let mut declared: HashMap<String, usize> = HashMap::new();
        for (file, program) in files {
            let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            for name in own_inherent_keys(program) {
                *declared.entry(format!("{stem}::{name}")).or_insert(0) += 1;
                *declared.entry(name).or_insert(0) += 1;
            }
        }
        RestoredModuleSignatures {
            declared,
            asserted: Vec::new(),
        }
    }

    /// Install one skipped module's recorded signatures (the local ones, by `is_local`) and remember its own
    /// functions' for [`Self::assert_into`].
    pub(super) fn install(
        &mut self,
        module: &SkippedModule<'_>,
        recorded: &SignatureRegistry,
        is_local: impl Fn(&str) -> bool,
        registry: &mut SignatureRegistry,
        local_converged: &mut HashMap<String, FunctionSignature>,
    ) {
        let own = own_inherent_keys(module.program);
        for (name, sig) in &recorded.signatures {
            if sig.param_ownership.is_empty() || !is_local(name) {
                continue;
            }
            for key in module.keys(name) {
                registry.signatures.insert(key, sig.clone());
            }
            local_converged.insert(name.clone(), sig.clone());
            if !own.contains(name) {
                continue;
            }
            let mut emitted = sig.clone();
            crate::codegen::rust::signature_promotion::wrap_converged_borrow_param_types(
                &mut emitted,
            );
            for key in module.keys(name) {
                // A key counted once is this module's; a module-path key that is neither the bare nor the stem key
                // names this file only.
                if self.declared.get(&key).is_none_or(|n| *n == 1) {
                    self.asserted.push((key, emitted.clone()));
                }
            }
        }
    }

    /// Put the emitted signatures back over whatever predictions wrote under their keys.
    pub(super) fn assert_into(&self, registry: &mut SignatureRegistry) {
        for (key, sig) in &self.asserted {
            registry.signatures.insert(key.clone(), sig.clone());
        }
    }

    /// The same for a file's analysis-time registry, for the keys it holds a copy of.
    pub(super) fn assert_into_holders<'r>(
        &self,
        registries: impl Iterator<Item = &'r mut SignatureRegistry>,
    ) {
        for registry in registries {
            for (key, sig) in &self.asserted {
                if let Some(held) = registry.signatures.get_mut(key) {
                    *held = sig.clone();
                }
            }
        }
    }
}

/// The keys of `program`'s free functions and inherent methods (a trait impl method's formals follow its trait).
fn own_inherent_keys(program: &Program<'_>) -> HashSet<String> {
    let mut keys = HashSet::new();
    for item in &program.items {
        match item {
            Item::Function { decl, .. } => {
                keys.insert(decl.name.clone());
            }
            Item::Impl { block, .. } if block.trait_name.is_none() => {
                let ty = block
                    .type_name
                    .split('<')
                    .next()
                    .unwrap_or(&block.type_name);
                keys.extend(block.functions.iter().map(|f| format!("{ty}::{}", f.name)));
            }
            _ => {}
        }
    }
    keys
}
