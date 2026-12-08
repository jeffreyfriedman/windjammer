//! Constraint generation via full AST walk.
//!
//! Phase 1A of the Safety-Typed IR pipeline. Walks the function body (expressions,
//! statements, calls) and emits first-principles constraints for the unified solver:
//!
//!   - `TypeIs` for literals, declared types, cast targets
//!   - `TypeEquals` for assignments, returns, call arguments, let bindings
//!   - `OwnershipIs` from usage patterns (field mutation, method calls)
//!   - `SharesRegion` for aliasing detection (multiple refs to same variable)
//!   - `IsNumeric`/`IsInteger`/`IsFloat` for arithmetic expressions
//!   - `NeedsClone` from the analyzer's clone sites (CLONE-ANALYZER, until C6 makes liveness the owner)
//!   - `HasEffects`/`EffectsUnion` for call-graph effect propagation
//!
//! Analyzer metadata is no longer seeded as ownership constraints — the solver
//! derives ownership from declared types, body usage, and registry call-site unification.

use crate::analyzer::{AnalyzedFunction, FunctionSignature, OwnershipMode, SignatureRegistry};
pub(crate) mod numeric;
mod stored;
mod opaque_receiver;
mod structure;
pub(crate) mod text_formals;
use numeric::{emit_numeric_class_constraint, is_int_literal_tree, literal_rule, literal_to_base_type};

use crate::ir::constraints::{Constraint, ConstraintOrigin, ConstraintSet, ConstraintVar};
use crate::ir::execution::{CallLocation, CallSite, ExecutionConstraint};
use crate::ir::node::{
    ir_function_name_from_decl, ownership_mode_from_param_type, ownership_mode_to_owned_type,
    param_ownership_seed_is_copy, parser_type_to_base_type,
};
use crate::ir::safety_type::{BaseType, EffectSet, ExecutionMode, OwnedType, Region};
use crate::parser::ast::core::{Expression, Pattern, Statement};
use crate::parser::ast::literals::Literal;
use crate::parser::ast::operators::{BinaryOp, UnaryOp};
use crate::parser::ast::types::Type;
use std::collections::HashMap;
use std::sync::OnceLock;

fn empty_struct_field_types() -> &'static HashMap<String, HashMap<String, Type>> {
    static EMPTY: OnceLock<HashMap<String, HashMap<String, Type>>> = OnceLock::new();
    EMPTY.get_or_init(HashMap::new)
}

/// Build a provenance record for a constraint (rule ID + use site).
fn origin(
    rule: &'static str,
    detail: impl Into<String>,
    loc: &crate::parser::SourceLocation,
) -> ConstraintOrigin {
    ConstraintOrigin {
        rule,
        detail: detail.into(),
        at: loc.as_ref().map(|l| (l.line, l.column)),
    }
}

/// Provenance for a constraint whose rule needs no per-site detail: the rule's catalog title.
fn tagged(rule: &'static str) -> ConstraintOrigin {
    ConstraintOrigin {
        rule,
        detail: crate::ir::explain::rules::rule(rule)
            .map(|r| r.title.to_string())
            .unwrap_or_default(),
        at: None,
    }
}

/// Maps between function entities and their constraint variables.
#[derive(Debug, Clone)]
pub struct ConstraintVarMap {
    /// Parameter name → constraint var
    pub params: std::collections::BTreeMap<String, ConstraintVar>,
    /// Return value constraint var
    pub return_var: ConstraintVar,
    /// Local variable name → constraint var (populated during body walk)
    pub locals: std::collections::BTreeMap<String, ConstraintVar>,
}

/// Result of constraint generation for a single function.
#[derive(Debug)]
pub struct FunctionConstraints {
    pub function_name: String,
    pub constraints: ConstraintSet,
    pub var_map: ConstraintVarMap,
    /// Callee names resolved from call expressions (for effect propagation).
    pub call_targets: Vec<String>,
    /// Taint constraints extracted from the AST (for the taint solver).
    pub taint_constraints: Vec<crate::ir::taint::TaintConstraint>,
    /// Execution mode constraints from `async`/`spawn` call prefixes (WJ-CONC-01).
    pub execution_constraints: Vec<ExecutionConstraint>,
    /// Integer literals (by their own source position) and their constraint vars, so the solved
    /// width can be published as the NUM-LITERAL-WIDTH fact.
    pub literal_vars: Vec<((usize, usize), ConstraintVar)>,
    /// Locals bound by exactly one pattern in the body (safe to publish by name).
    pub single_binding_locals: Vec<String>,
    /// Every binding of a local, each with its own variable (lexical scoping).
    pub binding_vars: Vec<(String, ConstraintVar)>,
    /// Values whose width the walk does not model (see `numeric::Unmodelled`).
    pub unmodelled: numeric::Unmodelled,
    /// NUM-USIZE index sources (`len()`, `count()`, by the call's source position) and their vars.
    pub index_sources: Vec<((usize, usize), ConstraintVar)>,
    /// NUM-USIZE index uses (`v[i]` operands).
    pub index_uses: Vec<ConstraintVar>,
    /// A value passed to a std method's generic slot (`v.push(x)`): (its conversion key, its var, the slot's var).
    pub element_stores: Vec<(crate::ir::numeric_facts::ConversionKey, ConstraintVar, ConstraintVar)>,
    /// Index uses whose expression can carry a conversion (`v[i]`, an argument at a `usize` formal): (key, var).
    pub index_use_keys: Vec<(crate::ir::numeric_facts::ConversionKey, ConstraintVar)>,
    /// Each read of a local or parameter (by the identifier's source position) and the variable of the binding it
    /// reads (lexical scoping): a width published per use names the right binding when a name is rebound.
    pub ident_uses: Vec<((usize, usize), ConstraintVar)>,
}

/// Walks the AST body and emits constraints for the unified solver.
struct AstConstraintWalker<'a, 'ast> {
    cs: ConstraintSet,
    param_vars: std::collections::BTreeMap<String, ConstraintVar>,
    local_vars: std::collections::BTreeMap<String, ConstraintVar>,
    /// Locals bound straight from another binding (`let kept = headers`): a store of one moves the other.
    let_aliases: std::collections::HashSet<String>,
    return_var: ConstraintVar,
    region_counter: u32,
    analyzed: &'a AnalyzedFunction<'ast>,
    /// Qualified callee names from call expressions (for effect call-graph).
    call_targets: Vec<String>,
    /// Taint constraints from this function's AST.
    taint_constraints: Vec<crate::ir::taint::TaintConstraint>,
    /// Execution mode constraints from `async`/`spawn` call prefixes.
    execution_constraints: Vec<ExecutionConstraint>,
    /// Optional signature registry for call-site unification.
    registry: Option<&'a SignatureRegistry>,
    /// Struct field types for resolving `deps.writer` → `Writer` (not outer `AppDeps`).
    struct_field_types: Option<&'a HashMap<String, HashMap<String, Type>>>,
    literal_vars: Vec<((usize, usize), ConstraintVar)>,
    index_sources: Vec<((usize, usize), ConstraintVar)>,
    index_uses: Vec<ConstraintVar>,
    element_stores: Vec<(crate::ir::numeric_facts::ConversionKey, ConstraintVar, ConstraintVar)>,
    index_use_keys: Vec<(crate::ir::numeric_facts::ConversionKey, ConstraintVar)>,
    ident_uses: Vec<((usize, usize), ConstraintVar)>,
    /// Declared types of annotated locals (`let q: VecDeque<int> = ...`), for receiver classification.
    local_decl_types: HashMap<String, BaseType>,
    /// Names bound by `for v in a..b`.
    range_loop_vars: std::collections::HashSet<String>,
    /// How many times each name is bound by a pattern (shadowed names are not published as local facts).
    bind_counts: std::collections::BTreeMap<String, u32>,
    /// Lexical scopes, innermost last: each `let`/`for`/pattern binding gets its own variable, so a
    /// name rebound in a later scope (`for j in ..` then `let mut j = ..`) is a different class.
    scopes: Vec<HashMap<String, ConstraintVar>>,
    /// Every binding (name, its own var), in walk order.
    binding_vars: Vec<(String, ConstraintVar)>,
    /// Static (parser) types of bindings, by their variable: the annotation, or the type of the initializer
    /// (option C stage C1: receiver types for the typed core surface).
    var_static_types: HashMap<ConstraintVar, Type>,
    /// The declared type a `match` value has when its arms agree on one (by the scrutinee's node).
    match_static_types: HashMap<usize, Type>,
    core_surface: Option<&'a crate::typing::core_surface::CoreSurface>,
    /// Negated integer literals and loop bindings whose element type is not modelled.
    numeric_unmodelled: numeric::Unmodelled,
    /// Call results whose structure the typed core surface fixed (their element relation is modelled).
    surface_typed: std::collections::HashSet<ConstraintVar>,
    /// Parameter types a typed std method gives a closure argument, keyed by (closure node, parameter index).
    closure_param_types: HashMap<(usize, usize), Type>,
    /// The value variable of each enclosing `loop` (innermost last): a `break v` is that loop's value.
    loop_values: Vec<ConstraintVar>,
    /// The declared type of the `let` whose initializer is the call being walked (`let a: P<f32> = P::new(3.0)`).
    expected_call_type: Option<Type>,
}

impl<'a, 'ast> AstConstraintWalker<'a, 'ast> {
    fn new(
        analyzed: &'a AnalyzedFunction<'ast>,
        registry: Option<&'a SignatureRegistry>,
        struct_field_types: Option<&'a HashMap<String, HashMap<String, Type>>>,
    ) -> Self {
        let mut cs = ConstraintSet::new();
        let mut param_vars = std::collections::BTreeMap::new();
        let mut region_counter: u32 = 1;

        // Create constraint vars for each parameter from declared types
        for param in &analyzed.decl.parameters {
            let var = cs.fresh_var();
            param_vars.insert(param.name.clone(), var);

            let base = parser_type_to_base_type(&param.type_);
            if base != BaseType::Inferred {
                cs.add_because(
                    Constraint::TypeIs(var, base.clone()),
                    origin(
                        "NUM-DECLARED",
                        format!("parameter `{}` is declared {:?}", param.name, base),
                        &None,
                    ),
                );
                emit_numeric_class_constraint(&mut cs, var, &base);
            }
        }

        if crate::ir::node::implicit_self_mode(analyzed).is_some() { param_vars.insert("self".to_string(), cs.fresh_var()); } // an implicit receiver is a parameter too
        // Ownership seeds: explicit borrows and Copy types only (bare non-Copy `T`: body usage, call sites, impl convergence).
        for param in &analyzed.decl.parameters {
            if let Some(&var) = param_vars.get(&param.name) {
                match &param.type_ {
                    Type::Reference(_) | Type::MutableReference(_) => {
                        let mode = ownership_mode_from_param_type(&param.type_);
                        let ownership = ownership_mode_to_owned_type(mode, &mut region_counter);
                        let (rule, what) = match mode {
                            OwnershipMode::MutBorrowed => ("OWN-PIN-MUTREF", "&mut"),
                            _ => ("OWN-PIN-REF", "&"),
                        };
                        cs.add_because(
                            Constraint::OwnershipIs(var, ownership),
                            origin(
                                rule,
                                format!("parameter `{}` is annotated `{}` in the source", param.name, what),
                                &None,
                            ),
                        );
                    }
                    ty if param_ownership_seed_is_copy(ty) => {
                        // Copy default is owned, but readonly body analysis (field access only)
                        // must beat the seed so APIs like `replay_to_lsn(..., through: &Lsn)` emit.
                        let analyzer_borrowed = analyzed
                            .inferred_ownership
                            .get(&param.name)
                            .is_some_and(|m| {
                                matches!(
                                    m,
                                    crate::analyzer::OwnershipMode::Borrowed
                                        | crate::analyzer::OwnershipMode::MutBorrowed
                                )
                            });
                        if !analyzer_borrowed {
                            cs.add_because(
                                Constraint::OwnershipIs(var, OwnedType::Owned),
                                origin(
                                    "OWN-COPY-SEED",
                                    format!("`{}` is a number, bool or string: passed by value unless a use needs more (param_ownership_seed_is_copy)", param.name),
                                    &None,
                                ),
                            );
                        }
                    }
                    _ => stored::seed_mut_declared_param(&mut cs, var, param),
                }
            }
        }

        // Returned parameters stay owned even when the body mutates them.
        for param_name in &analyzed.returned_parameters {
            if let Some(&var) = param_vars.get(param_name) {
                cs.add_because(
                    Constraint::OwnershipIs(var, OwnedType::Owned),
                    origin(
                        "OWN-RETURNED",
                        format!("`{}` is returned from the function", param_name),
                        &None,
                    ),
                );
            }
        }

        // Analyzer ownership as solver constraints (not codegen authority).
        // Conflicts resolve in the solver: Owned/MutRef beat Ref for passthrough callees.
        for (param_name, ownership_mode) in &analyzed.inferred_ownership {
            if analyzed.str_ref_optimizable_params.contains(param_name) {
                continue;
            }
            if let Some(&var) = param_vars.get(param_name) {
                let ownership = match ownership_mode {
                    OwnershipMode::Owned => OwnedType::Owned,
                    OwnershipMode::Borrowed => {
                        let r = Region::fresh(region_counter);
                        region_counter += 1;
                        OwnedType::Ref(r)
                    }
                    OwnershipMode::MutBorrowed => {
                        let r = Region::fresh(region_counter);
                        region_counter += 1;
                        OwnedType::MutRef(r)
                    }
                };
                cs.add_because(
                    Constraint::OwnershipIs(var, ownership),
                    origin(
                        "OWN-ANALYZER-SEED",
                        format!(
                            "analyzer pre-decided `{}` = {:?} (seed; ADR-0001 says the solver should decide)",
                            param_name, ownership_mode
                        ),
                        &None,
                    ),
                );
            }
        }

        // Apply inferred param type overrides from analyzer (type only, not ownership).
        for (idx, inferred_ty) in analyzed.inferred_param_types.iter().enumerate() {
            if let Some(param) = analyzed.decl.parameters.get(idx) {
                if let Some(&var) = param_vars.get(&param.name) {
                    let base = parser_type_to_base_type(&structure::expand_aliases(inferred_ty, &analyzed.type_aliases));
                    if base != BaseType::Inferred {
                        cs.add_because(Constraint::TypeIs(var, base.clone()), tagged("TY-ANALYZER-SEED"));
                        emit_numeric_class_constraint(&mut cs, var, &base);
                    }
                }
            }
        }

        // str_ref optimization: link to actual param var
        for param_name in &analyzed.str_ref_optimizable_params {
            if let Some(&var) = param_vars.get(param_name) {
                cs.add_because(Constraint::TypeIs(var, BaseType::String), tagged("OWN-STR-REF"));
                cs.add_because(
                    Constraint::OwnershipIs(var, OwnedType::Ref(Region::fresh(region_counter))),
                    origin(
                        "OWN-STR-REF",
                        format!("`{}` is read-only text: demoted to `&str`", param_name),
                        &None,
                    ),
                );
                region_counter += 1;
            }
        }

        // Return type constraint var
        let return_var = cs.fresh_var();
        let return_base = analyzed
            .decl
            .return_type
            .as_ref()
            .map(|rt| parser_type_to_base_type(&structure::expand_aliases(rt, &analyzed.type_aliases)))
            .unwrap_or(BaseType::Unit);
        if return_base != BaseType::Inferred {
            cs.add_because(Constraint::TypeIs(return_var, return_base.clone()), tagged("NUM-DECLARED"));
            emit_numeric_class_constraint(&mut cs, return_var, &return_base);
        }
        cs.add_because(Constraint::OwnershipIs(return_var, OwnedType::Owned), tagged("RET-OWNED"));

        Self {
            cs,
            param_vars,
            local_vars: std::collections::BTreeMap::new(),
            let_aliases: Default::default(),
            return_var,
            region_counter,
            analyzed,
            call_targets: Vec::new(),
            taint_constraints: Vec::new(),
            execution_constraints: Vec::new(),
            registry,
            struct_field_types,
            literal_vars: Vec::new(),
            index_sources: Vec::new(),
            index_uses: Vec::new(),
            element_stores: Vec::new(),
            index_use_keys: Vec::new(),
            ident_uses: Vec::new(),
            local_decl_types: HashMap::new(),
            range_loop_vars: std::collections::HashSet::new(),
            bind_counts: std::collections::BTreeMap::new(),
            scopes: vec![HashMap::new()],
            var_static_types: HashMap::new(),
            match_static_types: HashMap::new(),
            core_surface: None,
            binding_vars: Vec::new(),
            numeric_unmodelled: Default::default(),
            surface_typed: Default::default(),
            closure_param_types: HashMap::new(),
            loop_values: Vec::new(),
            expected_call_type: None,
        }
    }

    fn ownership_mode_to_owned(&mut self, mode: OwnershipMode) -> OwnedType {
        match mode {
            OwnershipMode::Owned => OwnedType::Owned,
            OwnershipMode::Borrowed => {
                let r = self.fresh_region();
                OwnedType::Ref(r)
            }
            OwnershipMode::MutBorrowed => {
                let r = self.fresh_region();
                OwnedType::MutRef(r)
            }
        }
    }

    /// Whether call argument `arg_index` is stored as an owned payload.
    /// Language-level constructors (`Some`/`Ok`/`Err`/PascalCase variants) do not
    /// require a registry; user constructors use resolved signatures.
    fn call_arg_is_owned_payload_store(
        &self,
        function: &Expression<'ast>,
        arg_index: usize,
        arg_count: usize,
    ) -> bool {
        match self.registry {
            Some(registry) => crate::analyzer::Analyzer::call_argument_stores_owned_payload(
                function, arg_index, arg_count, registry,
            ),
            None => crate::analyzer::Analyzer::is_language_level_call_payload_store(function),
        }
    }

    fn method_arg_is_owned_payload_store(
        &self,
        method: &str,
        receiver_type: Option<&str>,
        arg_index: usize,
        arg_count: usize,
    ) -> bool {
        match self.registry {
            Some(registry) => crate::analyzer::Analyzer::method_call_argument_stores_owned_payload(
                method,
                receiver_type,
                arg_index,
                arg_count,
                registry,
            ),
            None => crate::analyzer::Analyzer::is_language_level_method_payload_store(method),
        }
    }

    /// Params moved into struct/enum/Option payloads must stay Owned at the formal.
    fn emit_owned_for_stored_param_identifiers_inner(
        &mut self,
        expr: &Expression<'ast>,
        in_payload: bool,
    ) {
        match expr {
            Expression::Identifier { name, location } => {
                if in_payload {
                    // A local in scope (`let kept = headers`) takes the requirement too; its `let` flow
                    // edge carries it back to the parameter, as for OWN-RETURNED.
                    let local = self.scopes.iter().rev().find_map(|s| s.get(name)).copied().filter(|_| self.let_aliases.contains(name));
                    if let Some(var) = local.or_else(|| self.param_var(name)) {
                        self.cs.add_because(
                            Constraint::OwnershipIs(var, OwnedType::Owned),
                            origin(
                                "OWN-STORED",
                                format!("`{}` is moved into a struct/tuple/enum/collection payload", name),
                                location,
                            ),
                        );
                    }
                }
            }
            Expression::StructLiteral { fields, .. } => {
                for (_, field_expr) in fields {
                    self.emit_owned_for_stored_param_identifiers_inner(field_expr, true);
                }
            }
            Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => {
                for el in elements {
                    self.emit_owned_for_stored_param_identifiers_inner(el, true);
                }
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                for (i, (_, arg)) in arguments.iter().enumerate() {
                    let arg_in_payload =
                        self.call_arg_is_owned_payload_store(function, i, arguments.len());
                    self.emit_owned_for_stored_param_identifiers_inner(arg, arg_in_payload);
                }
            }
            Expression::MethodCall {
                method,
                arguments,
                object,
                ..
            } => {
                let receiver_type = self.receiver_type_name_for_method(object);
                for (i, (_, arg)) in arguments.iter().enumerate() {
                    let arg_in_payload = self.method_arg_is_owned_payload_store(
                        method,
                        receiver_type.as_deref(),
                        i,
                        arguments.len(),
                    );
                    self.emit_owned_for_stored_param_identifiers_inner(arg, arg_in_payload);
                }
            }
            _ => {}
        }
    }

    /// Unify call-site argument vars with callee formal expectations.
    fn emit_call_site_constraints(&mut self, sig: &FunctionSignature, arg_vars: &[ConstraintVar], arguments: &[(Option<String>, &'ast Expression<'ast>)]) {
        self.emit_call_site_constraints_declared(sig, arg_vars, arguments, None);
    }

    /// `declared`: the type the call's result is declared to have (`let a: P<f32> = P::new(..)`), which fixes the
    /// callee's generics.
    fn emit_call_site_constraints_declared(&mut self, sig: &FunctionSignature, arg_vars: &[ConstraintVar], arguments: &[(Option<String>, &'ast Expression<'ast>)], declared: Option<&Type>) {
        for (arg_index, &arg_var) in arg_vars.iter().enumerate() {
            let param_idx = sig.arg_param_index(arg_index);
            let expected_var = self.cs.fresh_var();
            let fixed = declared.and_then(|d| Self::declared_formal_type(sig, d, param_idx));

            if let Some(ty) = fixed
                .as_ref()
                .or_else(|| sig.formal_param_type(param_idx))
                .or_else(|| sig.param_types.get(param_idx))
            {
                let base = parser_type_to_base_type(&structure::expand_aliases(ty, &self.analyzed.type_aliases));
                self.note_opaque_formal(&base, arg_var);
                if base == BaseType::Usize {
                    // A `usize` formal is an index slot (ADR-0028): the argument keeps its class and is converted here.
                    self.index_slot_argument(arg_var, arguments.get(arg_index).map(|(_, a)| *a));
                } else if base != BaseType::Inferred {
                    self.cs.add_because(Constraint::TypeIs(expected_var, base), tagged("NUM-PROPAGATE"));
                }
            } else {
                self.numeric_unmodelled.opaque.push(arg_var);
            }

            if let Some(mode) = sig.param_ownership.get(param_idx).filter(|_| !self.link_recursive_formal(param_idx, arg_index, arg_var)) {
                let own = self.ownership_mode_to_owned(*mode);
                self.cs.add_because(
                    Constraint::OwnershipIs(expected_var, own),
                    origin(
                        "OWN-CALL-FORMAL",
                        format!(
                            "passed as argument {} to `{}`, whose formal is {:?}",
                            arg_index, sig.name, mode
                        ),
                        &None,
                    ),
                );
            }

            self.cs.add_because(Constraint::TypeEquals(arg_var, expected_var), tagged("NUM-PROPAGATE"));
            self.cs.add_because(
                Constraint::UsedAs(arg_var, expected_var),
                origin(
                    "OWN-CALL-FORMAL",
                    format!("argument {} of `{}` takes the formal's requirement", arg_index, sig.name),
                    &None,
                ),
            );
        }
    }

    /// Write callee return type (and language-level `.to_string()` / `.string()`) onto
    /// the call result so later call sites see Owned String, not the receiver type.
    fn emit_call_result_type_constraints(
        &mut self,
        result: ConstraintVar,
        sig: Option<&FunctionSignature>,
        method: Option<&str>,
        receiver: Option<ConstraintVar>,
    ) {
        if let Some(sig) = sig {
            if let Some(ret) = sig.return_type.as_ref() {
                let base = parser_type_to_base_type(ret);
                if numeric::is_self_type(ret) {
                    // A signature that returns `Self` (`Vec::to_vec`, `Vec::clone`) returns the receiver's own type:
                    // the result is the receiver's variable, never a type literally named `Self` (which would
                    // contradict the declared type of the binding and lose its element width).
                    if let (true, Some(recv)) = (sig.has_self_receiver, receiver) {
                        self.cs.add_because(Constraint::TypeEquals(result, recv), tagged("TY-CALL-RESULT"));
                    }
                } else if base != BaseType::Inferred {
                    self.cs.add_because(Constraint::TypeIs(result, base), tagged("TY-CALL-RESULT"));
                }
                let ret_own = self.ownership_mode_to_owned(sig.return_ownership);
                self.cs.add_because(Constraint::OwnershipIs(result, ret_own), tagged("RET-OWNED"));
            }
        }
        if method.is_some_and(crate::type_classification::is_language_level_owned_string_convert) {
            self.cs.add_because(Constraint::TypeIs(result, BaseType::String), tagged("TY-CALL-RESULT"));
            self.cs
                .add_because(Constraint::OwnershipIs(result, OwnedType::Owned), tagged("VAL-OWNED"));
        }
    }

    /// C3 lexical scope: inside `mod m`, a bare free call `f` is `m::f` when `m` defines it.
    /// A bare call names a free function: never a method of the same name (a trait's `list_webhooks(self, ..)`
    /// beside a free `list_webhooks(deps, ..)`), and nothing at all when a parameter or local shadows the name.
    fn resolve_free_callee_signature(&self, name: &str, arg_count: usize) -> Option<&FunctionSignature> {
        let name = name.strip_prefix("crate::").unwrap_or(name); // `crate::ffi::f(..)` is the function `ffi::f`
        let local = !name.contains("::") && (self.param_vars.contains_key(name) || self.scopes.iter().any(|s| s.contains_key(name)));
        let registry = self.registry.filter(|_| !local)?;
        let scoped = registry.scoped_key(&self.analyzed.module_path, name);
        // The bare key may hold a method: the call then names the free function the file imports by `use`.
        self.resolve_callee_signature(scoped.as_deref().unwrap_or(name), arg_count)
            .filter(|s| !s.has_self_receiver)
            .or_else(|| self.analyzed.imported_paths.get(name).and_then(|p| registry.imported_free_function(p)).map(|(_, s)| s))
    }

    fn resolve_callee_signature(
        &self,
        name: &str,
        arg_count: usize,
    ) -> Option<&FunctionSignature> {
        let registry = self.registry?;
        // C3: homonym methods with no unique candidate stay unresolved (no first-match guess).
        registry
            .get_signature(name)
            .or_else(|| registry.lookup_method(name))
            .or_else(|| registry.find_signature_by_name_and_arg_count(name, arg_count))
    }

    /// Resolve or create a constraint var for a variable name.
    fn resolve_var(&mut self, name: &str) -> ConstraintVar {
        if let Some(&v) = self.scopes.iter().rev().find_map(|s| s.get(name)) {
            return v;
        }
        if let Some(&v) = self.param_vars.get(name) {
            return v;
        }
        if let Some(&v) = self.local_vars.get(name) {
            return v;
        }
        let v = self.cs.fresh_var();
        self.local_vars.insert(name.to_string(), v);
        self.type_module_constant(name, v);
        v
    }

    fn fresh_region(&mut self) -> Region {
        let r = Region::fresh(self.region_counter);
        self.region_counter += 1;
        r
    }

    /// Extract a qualified callee name from a call target expression.
    /// Returns `Some("std::fs::read")` for path-like calls, `Some("foo")` for simple identifiers.
    fn extract_callee_name(expr: &Expression<'ast>) -> Option<String> {
        match expr {
            Expression::Identifier { name, .. } => Some(name.clone()),
            Expression::FieldAccess { object, field, .. } => {
                if let Some(prefix) = Self::extract_callee_name(object) {
                    Some(format!("{}::{}", prefix, field))
                } else {
                    Some(field.clone())
                }
            }
            _ => None,
        }
    }

    /// Resolve the Windjammer type name of a method receiver for `Type::method` lookup.
    /// Field projections (`deps.writer`) use the field's type, not the outer param.
    fn receiver_type_name_for_method(&self, object: &Expression<'ast>) -> Option<String> {
        let fields = match self.struct_field_types {
            Some(m) => m,
            None => empty_struct_field_types(),
        };
        crate::ir::receiver_type::infer_receiver_type_name(object, &self.analyzed.decl, fields)
    }

    /// MutRef the root param of a method receiver (`c.increment()`, `deps.writer.push(...)`).
    /// Readonly field methods must not MutRef the outer param.
    fn emit_mutref_on_receiver_root(&mut self, object: &Expression<'ast>) {
        let Some(root) = self.root_identifier(object) else {
            return;
        };
        if let Some(var) = self.param_var(&root) {
            let r = self.fresh_region();
            self.cs.add_because(
                Constraint::OwnershipIs(var, OwnedType::MutRef(r)),
                origin(
                    "OWN-MUT-RECEIVER",
                    format!("`{}` is the receiver of a `&mut self` method", root),
                    &object.location(),
                ),
            );
        }
    }

    fn emit_execution_call_mode(
        &mut self,
        inner: &Expression<'ast>,
        mode: ExecutionMode,
        location: &crate::parser::SourceLocation,
    ) {
        let callee = match inner {
            Expression::Call { function, .. } => Self::extract_callee_name(function),
            _ => Self::extract_callee_name(inner),
        };
        if let Some(callee) = callee {
            let call_location = location
                .as_ref()
                .map(|loc| CallLocation {
                    file: loc.file.to_string_lossy().into_owned(),
                    line: loc.line,
                    col: loc.column,
                })
                .unwrap_or(CallLocation {
                    file: String::new(),
                    line: 0,
                    col: 0,
                });
            self.execution_constraints
                .push(ExecutionConstraint::CallMode {
                    site: CallSite {
                        callee,
                        mode,
                        location: call_location,
                    },
                });
        }
    }

    /// Walk the entire function body.
    fn walk_body(&mut self) {
        let analyzed = self.analyzed;
        let body = &analyzed.decl.body;
        // The trailing expression (or the tails of a trailing `if`/`match`) is the function's value.
        let tails = if self.analyzed.decl.return_type.is_some() {
            self.walk_block_value(body)
        } else {
            for stmt in body {
                self.walk_statement(stmt);
            }
            Vec::new()
        };
        if let Some(Statement::Expression { expr, .. }) = body.last().map(|s| &**s) {
            self.type_wrapped_return_payload(expr);
        }
        for val_var in tails {
            self.cs.add_because(Constraint::TypeEquals(self.return_var, val_var), tagged("TY-UNIFY"));
            self.cs.add_because(
                Constraint::UsedAs(val_var, self.return_var),
                origin("OWN-RETURNED", "tail expression: the function's value must be owned", &None),
            );
        }
    }

    fn walk_statements(&mut self, stmts: &[&'ast Statement<'ast>]) {
        for stmt in stmts {
            self.walk_statement(stmt);
        }
    }

    /// Walk a nested block in its own lexical scope.
    fn walk_scoped(&mut self, stmts: &[&'ast Statement<'ast>]) {
        self.scopes.push(HashMap::new());
        self.walk_statements(stmts);
        self.scopes.pop();
    }

    /// [`Self::walk_block_value`] in its own lexical scope.
    fn walk_scoped_block_value(&mut self, stmts: &[&'ast Statement<'ast>]) -> Vec<ConstraintVar> {
        self.scopes.push(HashMap::new());
        let out = self.walk_block_value(stmts);
        self.scopes.pop();
        out
    }

        /// A fresh variable for a new binding of `name` in the innermost scope.
    fn bind_name(&mut self, name: &str) -> ConstraintVar {
        *self.bind_counts.entry(name.to_string()).or_insert(0) += 1;
        let v = self.cs.fresh_var();
        if let Some(top) = self.scopes.last_mut() {
            top.insert(name.to_string(), v);
        }
        self.local_vars.insert(name.to_string(), v);
        self.binding_vars.push((name.to_string(), v));
        v
    }

    fn walk_statement(&mut self, stmt: &Statement<'ast>) {
        match stmt {
            Statement::Let {
                pattern,
                mutable,
                type_,
                value,
                else_block,
                ..
            } => {
                self.expected_call_type = type_.clone().filter(|_| matches!(&**value, Expression::Call { .. }));
                let val_var = self.walk_expression(value);
                self.expected_call_type = None;
                self.emit_owned_for_mut_local_of_param(*mutable, pattern, value);
                if let (Pattern::Identifier(n) | Pattern::MutBinding(n), Expression::Identifier { .. }) = (pattern, &**value) {
                    self.let_aliases.insert(n.clone());
                }
                if let (Pattern::Identifier(n) | Pattern::MutBinding(n), None) = (pattern, type_) {
                    if let Some(b) = self.receiver_declared_base(value) {
                        self.local_decl_types.insert(n.clone(), b);
                    }
                }
                let static_ty = type_.clone().or_else(|| self.surface_shape(value));
                let bound_var = self.bind_pattern(pattern);
                self.record_let_binding_types(pattern, type_.as_ref(), value, bound_var, static_ty);
                self.cs.add_because(Constraint::TypeEquals(bound_var, val_var), tagged("TY-UNIFY"));
                if matches!(pattern, Pattern::Identifier(_) | Pattern::MutBinding(_)) {
                    self.cs.add_because(
                        Constraint::UsedAs(val_var, bound_var),
                        origin("OWN-LATTICE", "bound to a local: the value meets the local's requirements", &value.location()),
                    );
                }
                if let Some(ty) = type_ {
                    let base = parser_type_to_base_type(&structure::expand_aliases(ty, &self.analyzed.type_aliases));
                    if let Pattern::Identifier(n) | Pattern::MutBinding(n) = pattern {
                        self.local_decl_types.insert(n.clone(), base.clone());
                    }
                    if base != BaseType::Inferred {
                        self.cs.add_because(Constraint::TypeIs(bound_var, base.clone()), tagged("NUM-DECLARED"));
                        emit_numeric_class_constraint(&mut self.cs, bound_var, &base);
                    }
                }
                if let Some(else_stmts) = else_block {
                    self.walk_statements(else_stmts);
                }
            }

            Statement::Const {
                type_, value, name, ..
            } => {
                let val_var = self.walk_expression(value);
                let var = self.resolve_var(name);
                self.cs.add_because(Constraint::TypeEquals(var, val_var), tagged("TY-UNIFY"));
                let base = parser_type_to_base_type(type_);
                if base != BaseType::Inferred {
                    self.cs.add_because(Constraint::TypeIs(var, base.clone()), tagged("NUM-DECLARED"));
                    emit_numeric_class_constraint(&mut self.cs, var, &base);
                }
            }

            Statement::Static {
                type_, value, name, ..
            } => {
                let val_var = self.walk_expression(value);
                let var = self.resolve_var(name);
                self.cs.add_because(Constraint::TypeEquals(var, val_var), tagged("TY-UNIFY"));
                let base = parser_type_to_base_type(type_);
                if base != BaseType::Inferred {
                    self.cs.add_because(Constraint::TypeIs(var, base.clone()), tagged("NUM-DECLARED"));
                    emit_numeric_class_constraint(&mut self.cs, var, &base);
                }
            }

            Statement::Assignment { target, value, compound_op, .. } => {
                let target_var = self.walk_expression(target);
                let val_var = self.walk_expression(value);
                // `a *= b` is arithmetic: an integer `b` may meet a float `a` (the backend converts it).
                let c = if compound_op.is_some() { Constraint::NumericPeers(target_var, val_var, None) } else { Constraint::TypeEquals(target_var, val_var) };
                self.cs.add_because(c, tagged("TY-UNIFY"));
                self.detect_mutation_target(target);
                self.emit_stored_by_assignment(target, value);
            }

            Statement::Return { value, .. } => {
                if let Some(val) = value {
                    let val_var = self.walk_expression(val);
                    self.type_wrapped_return_payload(val);
                    self.cs
                        .add_because(Constraint::TypeEquals(self.return_var, val_var), tagged("TY-UNIFY"));
                    self.cs.add_because(
                        Constraint::UsedAs(val_var, self.return_var),
                        origin("OWN-RETURNED", "returned: the value must be owned", &val.location()),
                    );
                }
            }

            Statement::Expression { expr, .. } => {
                self.walk_expression(expr);
            }

            Statement::If {
                condition,
                then_block,
                else_block,
                ..
            } => {
                let cond_var = self.walk_expression(condition);
                self.cs.add_because(Constraint::TypeIs(cond_var, BaseType::Bool), tagged("TY-BOOL"));
                self.walk_scoped(then_block);
                if let Some(else_stmts) = else_block {
                    self.walk_scoped(else_stmts);
                }
            }

            Statement::Match { value, arms, .. } => {
                let value_var = self.walk_expression(value);
                let _ = self.walk_match_arms(value_var, value, arms);
            }

            Statement::For { pattern, iterable, body, .. } => {
                self.scopes.push(HashMap::new());
                if let Expression::Range { start, end, .. } = iterable {
                    // `for i in a..b`: the loop variable has the bounds' integer type (NUM-MIXED), so a
                    // literal compared with `i` inside the body takes that width.
                    let s = self.walk_expression(start);
                    let e = self.walk_expression(end);
                    self.cs.add_because(Constraint::TypeEquals(s, e), tagged("TY-UNIFY"));
                    self.cs.add_because(Constraint::IsNumeric(s), tagged("NUM-MIXED"));
                    if let Pattern::Identifier(n) | Pattern::MutBinding(n) = pattern {
                        self.range_loop_vars.insert(n.clone());
                    }
                    let loop_var = self.bind_pattern(pattern);
                    self.cs.add_because(Constraint::TypeEquals(loop_var, s), tagged("TY-UNIFY"));
                } else {
                    if let Expression::Unary { op: UnaryOp::MutRef, operand, .. } = iterable {
                        self.writing_loop_target(operand);
                    }
                    let it = self.walk_expression(iterable);
                    let loop_var = self.bind_loop_pattern(pattern, iterable);
                    self.type_loop_element(loop_var, it, iterable);
                }
                self.walk_statements(body);
                self.scopes.pop();
            }

            Statement::Loop { body, .. } => {
                let _ = self.walk_loop(body);
            }

            Statement::While {
                condition, body, ..
            } => {
                let cond_var = self.walk_expression(condition);
                self.cs.add_because(Constraint::TypeIs(cond_var, BaseType::Bool), tagged("TY-BOOL"));
                self.walk_scoped(body);
            }

            Statement::Defer { statement, .. } => {
                self.walk_statement(statement);
            }

            Statement::Break { value, .. } => self.walk_break_value(*value),
            Statement::Continue { .. } | Statement::Use { .. } => {}
        }
    }

    /// OWN-READ-FIELD: a field projection of a parameter that the analyzer reads as a borrow
    /// (or a Copy-seeded parameter) borrows the root parameter.
    fn emit_read_field_ref(&mut self, object: &Expression<'ast>, expr: &Expression<'ast>) {
        if let Some(name) = self.root_identifier(object) {
            if let Some(var) = self.param_var(&name) {
                let readonly_borrow = self
                    .analyzed
                    .inferred_ownership
                    .get(&name)
                    .is_some_and(|m| {
                        matches!(
                            m,
                            crate::analyzer::OwnershipMode::Borrowed
                                | crate::analyzer::OwnershipMode::MutBorrowed
                        )
                    });
                let copy_field_read = self
                    .analyzed
                    .decl
                    .parameters
                    .iter()
                    .find(|p| p.name == name)
                    .is_some_and(|p| param_ownership_seed_is_copy(&p.type_));
                if readonly_borrow || copy_field_read {
                    let r = self.fresh_region();
                    self.cs.add_because(
                        Constraint::OwnershipIs(var, OwnedType::Ref(r)),
                        origin(
                            "OWN-READ-FIELD",
                            format!("`{}` is only read through a field projection", name),
                            &expr.location(),
                        ),
                    );
                }
            }
        }
    }

    /// Constraints of a literal: an unsuffixed integer is a soft class (NUM-PROPAGATE, defaulting to
    /// `int` = i64 in the solver), everything else has its exact type.
    fn walk_literal(&mut self, value: &Literal, location: &crate::parser::SourceLocation) -> ConstraintVar {
        let var = self.cs.fresh_var();
        if let Literal::Int(_) = value {
            self.cs.add_because(
                Constraint::IsInteger(var),
                origin("NUM-DEFAULT-INT", "unsuffixed integer literal: width from its uses, else int (i64)", location),
            );
            if let Some(l) = location {
                self.literal_vars.push(((l.line, l.column), var));
            }
            return var;
        }
        if let Literal::Float(_) = value {
            return self.walk_float_literal(var, location);
        }
        let base = literal_to_base_type(value);
        self.cs.add_because(
            Constraint::TypeIs(var, base.clone()),
            origin(literal_rule(value), format!("literal {:?} is {:?}", value, base), location),
        );
        emit_numeric_class_constraint(&mut self.cs, var, &base);
        var
    }

    /// Walk an expression, returning a constraint var representing its result type.
    fn walk_expression(&mut self, expr: &Expression<'ast>) -> ConstraintVar {
        match expr {
            Expression::Literal { value, location } => self.walk_literal(value, location),

            Expression::Identifier { name, location, .. } => {
                let v = self.resolve_identifier(name);
                if let Some(l) = location {
                    self.ident_uses.push(((l.line, l.column), v));
                }
                v
            }

            Expression::Binary {
                left, op, right, ..
            } => {
                let l = self.walk_expression(left);
                let r = self.walk_expression(right);
                let result = self.cs.fresh_var();
                // Constant folding prints `8 + 4 + 16` as one literal at the expression's position.
                if is_arithmetic_op(op) && is_int_literal_tree(left) && is_int_literal_tree(right) {
                    if let Some(loc) = expr.location() {
                        self.literal_vars.push(((loc.line, loc.column), l));
                    }
                }

                if self.emit_operator_impl(op, left, right, r, result) {
                    // A user type's operator: its declared `impl` types the right operand and the result.
                } else if is_comparison_op(op) {
                    // Comparisons: operands should be same type, result is bool
                    self.cs.add_because(Constraint::TypeEquals(l, r), tagged("TY-UNIFY"));
                    self.cs.add_because(Constraint::TypeIs(result, BaseType::Bool), tagged("TY-BOOL"));
                } else if is_logical_op(op) {
                    // Logical ops: operands and result are bool
                    self.cs.add_because(Constraint::TypeIs(l, BaseType::Bool), tagged("TY-BOOL"));
                    self.cs.add_because(Constraint::TypeIs(r, BaseType::Bool), tagged("TY-BOOL"));
                    self.cs.add_because(Constraint::TypeIs(result, BaseType::Bool), tagged("TY-BOOL"));
                } else if is_arithmetic_op(op) {
                    // Arithmetic: operands one numeric class (unless an integer meets a float: mixed arithmetic, which the
                    // backend converts), result their class (or the float side's).
                    self.cs.add_because(Constraint::NumericPeers(l, r, Some(result)), tagged("TY-UNIFY"));
                    self.cs.add_because(Constraint::IsNumeric(l), tagged("NUM-MIXED"));
                    self.cs.add_because(Constraint::IsNumeric(r), tagged("NUM-MIXED"));
                } else if is_bitwise_op(op) {
                    // Bitwise: operands same integer type, result same type
                    self.cs.add_because(Constraint::TypeEquals(l, r), tagged("TY-UNIFY"));
                    self.cs.add_because(Constraint::TypeEquals(result, l), tagged("TY-UNIFY"));
                    self.cs.add_because(Constraint::IsInteger(l), tagged("NUM-MIXED"));
                    self.cs.add_because(Constraint::IsInteger(r), tagged("NUM-MIXED"));
                } else {
                    // Other binary ops: unify operands and result
                    self.cs.add_because(Constraint::TypeEquals(l, r), tagged("TY-UNIFY"));
                    self.cs.add_because(Constraint::TypeEquals(result, l), tagged("TY-UNIFY"));
                }
                result
            }

            Expression::Unary { op, operand, .. } => {
                let inner = self.walk_expression(operand);
                let result = self.cs.fresh_var();
                match op {
                    crate::parser::ast::operators::UnaryOp::Not => {
                        self.cs.add_because(Constraint::TypeIs(result, BaseType::Bool), tagged("TY-BOOL"));
                    }
                    crate::parser::ast::operators::UnaryOp::Neg => {
                        // Constant folding prints `-1` as one literal at the `-`: key the width there too.
                        if let (Expression::Literal { value: Literal::Int(_), .. }, Some(l)) = (&**operand, expr.location()) {
                            self.literal_vars.push(((l.line, l.column), inner));
                            self.numeric_unmodelled.negated_literals.push(inner);
                        }
                        // `-1.0` is printed as one literal at the `-` too.
                        if let (Expression::Literal { value: Literal::Float(_), .. }, Some(l)) = (&**operand, expr.location()) {
                            self.literal_vars.push(((l.line, l.column), inner));
                        }
                        self.cs.add_because(Constraint::TypeEquals(result, inner), tagged("TY-UNIFY"));
                        self.cs.add_because(Constraint::IsNumeric(inner), tagged("NUM-MIXED"));
                    }
                    _ => {
                        self.cs.add_because(Constraint::TypeEquals(result, inner), tagged("TY-UNIFY"));
                    }
                }
                result
            }

            Expression::Call {
                function,
                arguments,
                ..
            } => {
                let expected_type = self.expected_call_type.take();
                for (i, (_, arg)) in arguments.iter().enumerate() {
                    let arg_in_payload =
                        self.call_arg_is_owned_payload_store(function, i, arguments.len());
                    self.emit_owned_for_stored_param_identifiers_inner(arg, arg_in_payload);
                }
                let _callee_var = self.walk_expression(function);
                let mut arg_vars = Vec::new();
                for (_label, arg_expr) in arguments {
                    arg_vars.push(self.walk_expression(arg_expr));
                }
                let result = self.cs.fresh_var();

                if let Some(callee_name) = Self::extract_callee_name(function) {
                    self.call_targets.push(callee_name.clone());
                    self.emit_variant_payload_types(&callee_name, &arg_vars, arguments);
                    let structural = self.prelude_constructor_parts(&callee_name, result, &arg_vars)
                        || self.emit_surface_static_call(&callee_name, arguments, &arg_vars, result)
                        || self.intrinsic_call(&callee_name, &arg_vars);

                    if structural {
                    } else if let Some(sig) = self
                        .resolve_free_callee_signature(&callee_name, arguments.len())
                        .cloned()
                    {
                        self.emit_call_site_constraints_declared(&sig, &arg_vars, arguments, expected_type.as_ref());
                        self.emit_call_result_type_constraints(result, Some(&sig), None, None);
                    } else if !self.call_is_modelled(&callee_name) {
                        self.numeric_unmodelled.opaque.extend(arg_vars.iter().copied().chain([result]));
                    }

                    let callee_effects =
                        crate::ir::effects::effects_for_runtime_callee(&callee_name);
                    if !callee_effects.is_empty() {
                        self.cs.add_because(
                            Constraint::HasEffects(result, EffectSet::from_iter(callee_effects)),
                            tagged("EFF-CALL"),
                        );
                    }

                    self.emit_taint_for_call(&callee_name, &self.analyzed.decl.name.clone());
                }

                self.cs.add_because(Constraint::EffectsUnion(result, arg_vars), tagged("EFF-CALL"));
                result
            }

            Expression::MethodCall { object, arguments, method, .. } => self.walk_method_call(expr, object, method, arguments),

            Expression::FieldAccess { object, .. } => self.walk_field_access(object, expr),

            Expression::StructLiteral { name, fields, .. } => {
                let result = self.cs.fresh_var();
                for (field_name, field_expr) in fields {
                    self.emit_owned_for_stored_param_identifiers_inner(field_expr, true);
                    let v = self.walk_expression(field_expr);
                    self.type_struct_literal_field(name, field_name, v);
                }
                self.cs
                    .add_because(Constraint::OwnershipIs(result, OwnedType::Owned), tagged("VAL-OWNED"));
                result
            }

            Expression::MapLiteral { pairs, .. } => {
                let result = self.cs.fresh_var();
                for (key, val) in pairs {
                    let (k, v) = (self.walk_expression(key), self.walk_expression(val));
                    self.cs.add_because(Constraint::HasPart(result, crate::ir::constraints::Part::Key, k), tagged("NUM-ELEMENT"));
                    self.cs.add_because(Constraint::HasPart(result, crate::ir::constraints::Part::Value, v), tagged("NUM-ELEMENT"));
                }
                self.cs
                    .add_because(Constraint::OwnershipIs(result, OwnedType::Owned), tagged("VAL-OWNED"));
                result
            }

            Expression::Range { start, end, .. } => {
                let s = self.walk_expression(start);
                let e = self.walk_expression(end);
                self.cs.add_because(Constraint::TypeEquals(s, e), tagged("TY-UNIFY"));
                self.cs.add_because(Constraint::IsNumeric(s), tagged("NUM-MIXED"));
                let result = self.cs.fresh_var();
                // A range is a sequence of its bounds' type (`for i in (1..=5).rev()`).
                self.cs.add_because(Constraint::HasPart(result, crate::ir::constraints::Part::Elem, s), tagged("NUM-ELEMENT"));
                result
            }

            Expression::Closure { parameters, body, .. } => self.walk_closure(expr, parameters, body),

            Expression::Cast { expr, type_, .. } => {
                self.walk_expression(expr);
                let result = self.cs.fresh_var();
                let base = parser_type_to_base_type(type_);
                if base != BaseType::Inferred {
                    self.cs.add_because(Constraint::TypeIs(result, base.clone()), tagged("NUM-CAST"));
                    emit_numeric_class_constraint(&mut self.cs, result, &base);
                }
                result
            }

            Expression::Index { object, index, .. } => {
                let obj_var = self.walk_expression(object);
                // NUM-USIZE (ADR-0028): an index (or a slice bound) is an index use.
                let idx_var = match index {
                    Expression::Range { start, end, .. } => {
                        let s = self.walk_expression(start);
                        let e = self.walk_expression(end);
                        self.cs.add_because(Constraint::TypeEquals(s, e), tagged("TY-UNIFY"));
                        s
                    }
                    other => self.walk_expression(other),
                };
                self.cs.add_because(Constraint::IsNumeric(idx_var), tagged("NUM-INDEX"));
                self.index_uses.push(idx_var);
                self.index_conversion_site(object, index, idx_var);
                self.cs.add_because(
                    Constraint::PrefersUsize(idx_var),
                    origin("NUM-USIZE", "an index: an index class unless a width is declared", &index.location()),
                );
                let result = self.cs.fresh_var();
                self.index_parts(obj_var, index, result);
                result
            }

            Expression::Tuple { elements, .. } => {
                let result = self.cs.fresh_var();
                let mut field_vars = Vec::new();
                for elem in elements {
                    if let Expression::Identifier { name, .. } = elem {
                        if let Some(var) = self.param_var(name) {
                            self.cs.add_because(
                                Constraint::OwnershipIs(var, OwnedType::Owned),
                                origin(
                                    "OWN-STORED",
                                    format!("`{}` is moved into a tuple", name),
                                    &elem.location(),
                                ),
                            );
                        }
                    }
                    field_vars.push(self.walk_expression(elem));
                }
                self.tuple_parts(result, &field_vars);
                result
            }

            Expression::Array { elements, .. } => self.walk_collection_literal(elements),

            Expression::MacroInvocation { name, args, delimiter, is_repeat, .. } => self.walk_macro(name, args, delimiter, *is_repeat),

            Expression::TryOp { expr, .. } => {
                let inner = self.walk_expression(expr);
                let result = self.cs.fresh_var();
                let _ = inner;
                result
            }

            Expression::Await { expr, .. } => {
                let inner = self.walk_expression(expr);
                let result = self.cs.fresh_var();
                let _ = inner;
                result
            }

            // ADR-0004 tasks, scopes and `select` (constraint_gen/structure.rs)
            Expression::AsyncCall { expr, location, .. } => self.walk_task(expr, ExecutionMode::Async, location),
            Expression::SpawnCall { expr, location, .. } => self.walk_task(expr, ExecutionMode::Spawn, location),
            Expression::Scope { body, .. } => {
                self.walk_expression(body);
                self.cs.fresh_var()
            }
            Expression::Select { arms, .. } => self.walk_select(arms),

            Expression::Block { statements, .. } => {
                let tails = self.walk_scoped_block_value(statements);
                let result = self.cs.fresh_var();
                // A block's value is its tail (or the tails of its `if`/`match` branches): whatever
                // the block's value is used for is required of each of them (`let c = if p { a } else { b }`).
                for t in tails {
                    self.cs.add_because(Constraint::TypeEquals(t, result), tagged("TY-UNIFY"));
                    self.cs.add_because(
                        Constraint::UsedAs(t, result),
                        origin("OWN-LATTICE", "value of a block or branch flows to the block's result", &None),
                    );
                }
                result
            }
        }
    }

    /// Walk a statement list that produces a value; returns the constraint vars of the value
    /// positions (the last expression, or the last expressions of each `if`/`match` branch).
    fn walk_block_value(&mut self, stmts: &[&'ast Statement<'ast>]) -> Vec<ConstraintVar> {
        let Some((last, init)) = stmts.split_last() else { return Vec::new() };
        for s in init {
            self.walk_statement(s);
        }
        match last {
            Statement::Expression { expr, .. } => vec![self.walk_expression(expr)],
            Statement::If { condition, then_block, else_block, .. } => {
                let cond_var = self.walk_expression(condition);
                self.cs.add_because(Constraint::TypeIs(cond_var, BaseType::Bool), tagged("TY-BOOL"));
                let mut out = self.walk_scoped_block_value(then_block);
                if let Some(else_stmts) = else_block {
                    out.extend(self.walk_scoped_block_value(else_stmts));
                }
                out
            }
            Statement::Match { value, arms, .. } => {
                let value_var = self.walk_expression(value);
                self.walk_match_arms(value_var, value, arms)
            }
            Statement::Loop { body, .. } => vec![self.walk_loop(body)],
            other => {
                self.walk_statement(other);
                Vec::new()
            }
        }
    }

    /// OWN-CONSUMING-METHOD (convergence plan C5, category 5): `t.into()` where `t: T` and `T` is one of
    /// the function's type parameters. The trait method takes `self` by value, so `t` is owned.
    fn emit_consuming_method_on_generic_param(&mut self, object: &Expression, method: &str, obj_var: ConstraintVar) {
        if !matches!(method, "into" | "try_into" | "into_iter") {
            return;
        }
        let Expression::Identifier { name, .. } = object else { return };
        let Some(param) = self.analyzed.decl.parameters.iter().find(|p| &p.name == name) else { return };
        let generic = match &param.type_ {
            Type::Generic(g) => Some(g.as_str()),
            Type::Custom(g) => Some(g.as_str()),
            _ => None,
        };
        if generic.is_some_and(|g| self.analyzed.decl.type_params.iter().any(|tp| tp.name == g)) {
            self.cs.add_because(
                Constraint::OwnershipIs(obj_var, OwnedType::Owned),
                origin(
                    "OWN-CONSUMING-METHOD",
                    format!("`{}.{}()` consumes the generic parameter `{}`", name, method, name),
                    &object.location(),
                ),
            );
        }
    }

    /// OWN-STORED (D-OWN-STORE-ASSIGN, owner-recommended): a parameter assigned into a field or
    /// element (`self.items = volume`) is moved there, so it is owned, exactly like `push(volume)`.
    fn emit_stored_by_assignment(&mut self, target: &Expression<'ast>, value: &Expression<'ast>) {
        let (Expression::FieldAccess { .. } | Expression::Index { .. }, Expression::Identifier { name, location }) = (target, value) else { return };
        if let Some(var) = self.param_var(name) {
            self.cs.add_because(
                Constraint::OwnershipIs(var, OwnedType::Owned),
                origin("OWN-STORED", format!("`{}` is moved into a field or element by assignment", name), location),
            );
        }
    }

    /// Detect mutation target and emit OwnershipIs(MutRef) on the root object.
    fn detect_mutation_target(&mut self, target: &Expression<'ast>) {
        match target {
            Expression::FieldAccess { object, .. } | Expression::Index { object, .. } => {
                let root_name = self.root_identifier(object);
                if let Some(name) = root_name {
                    if let Some(var) = self.param_var(&name) {
                        let r = self.fresh_region();
                        self.cs.add_because(
                            Constraint::OwnershipIs(var, OwnedType::MutRef(r)),
                            origin(
                                "OWN-MUT-ASSIGN",
                                format!("a field or element of `{}` is assigned", name),
                                &target.location(),
                            ),
                        );
                    }
                }
            }
            Expression::Identifier { name, .. } => {
                if let Some(var) = self.param_var(name) {
                    let r = self.fresh_region();
                    self.cs.add_because(
                        Constraint::OwnershipIs(var, OwnedType::MutRef(r)),
                        origin(
                            "OWN-MUT-ASSIGN",
                            format!("`{}` is reassigned", name),
                            &target.location(),
                        ),
                    );
                }
            }
            _ => {}
        }
    }

    /// Extract the root identifier name from a chain of field accesses / indexing.
    /// OWN-WRITING-LOOP (ADR-0049): `for p in mut v` writes `v`'s elements, so a parameter at the root of `v` is `&mut`.
    fn writing_loop_target(&mut self, place: &Expression<'ast>) {
        let Some(name) = self.root_identifier(place) else { return };
        let Some(var) = self.param_var(&name) else { return };
        let r = self.fresh_region();
        self.cs.add_because(
            Constraint::OwnershipIs(var, OwnedType::MutRef(r)),
            origin("OWN-WRITING-LOOP", format!("`for .. in mut` writes the elements of `{}`", name), &place.location()),
        );
    }

    fn root_identifier(&self, expr: &Expression<'ast>) -> Option<String> {
        match expr {
            Expression::Identifier { name, .. } => Some(name.clone()),
            Expression::FieldAccess { object, .. } | Expression::Index { object, .. } => {
                self.root_identifier(object)
            }
            _ => None,
        }
    }

    /// Emit NeedsClone constraints from the analyzer's clone sites.
    fn emit_clone_constraints(&mut self) {
        for ((var_name, stmt_idx), reason) in &self.analyzed.auto_clone_analysis.clone_sites {
            let var = self.resolve_var(var_name);
            self.cs.add_because(
                Constraint::NeedsClone(var),
                origin(
                    "CLONE-ANALYZER",
                    format!(
                        "analyzer auto_clone: `{}` at statement #{} ({:?})",
                        var_name, stmt_idx, reason
                    ),
                    &None,
                ),
            );
        }
    }

    /// Emit mutation constraints from analyzer (secondary source).
    fn emit_mutation_constraints(&mut self) {
        for var_name in &self.analyzed.mutated_variables {
            self.resolve_var(var_name);
        }
        for param_name in &self.analyzed.mutated_parameters {
            if let Some(&var) = self.param_vars.get(param_name) {
                let r = self.fresh_region();
                self.cs.add_because(
                    Constraint::OwnershipIs(var, OwnedType::MutRef(r)),
                    origin(
                        "OWN-MUT-ANALYZER",
                        format!("analyzer reports `{}` mutated (mutation_detection)", param_name),
                        &None,
                    ),
                );
            }
        }
    }

    /// Emit taint constraints for a call target.
    fn emit_taint_for_call(&mut self, callee_name: &str, fn_name: &str) {
        use crate::ir::taint::{TaintConstraint, TaintVar};

        if let Some(source_kind) = crate::ir::taint::taint_source_for_callee(callee_name) {
            let var_name = format!("{}::{}", fn_name, callee_name);
            self.taint_constraints.push(TaintConstraint::IsSource {
                var: TaintVar::new(&var_name),
                source_kind,
            });
        }

        if let Some(sink_desc) = crate::ir::taint::taint_sink_for_callee(callee_name) {
            let var_name = format!("{}::arg0", callee_name);
            self.taint_constraints.push(TaintConstraint::RequiresClean {
                var: TaintVar::new(&var_name),
                sink: format!("{} ({})", callee_name, sink_desc),
            });
        }

        if crate::ir::taint::is_sanitizer_callee(callee_name) {
            let input_name = format!("{}::input", callee_name);
            let output_name = format!("{}::output", callee_name);
            self.taint_constraints.push(TaintConstraint::Sanitizes {
                input: TaintVar::new(&input_name),
                output: TaintVar::new(&output_name),
                sanitizer: callee_name.to_string(),
            });
        }
    }

    /// Params whose fields are returned (partial move) stay owned at the formal.
    fn emit_return_field_consumption_constraints(&mut self) {
        for stmt in &self.analyzed.decl.body {
            let value = match stmt {
                Statement::Return { value: Some(v), .. } => v,
                _ => continue,
            };
            if let Expression::FieldAccess { object, .. } = value {
                if let Some(name) = self.root_identifier(object) {
                    if let Some(var) = self.param_var(&name) {
                        self.cs.add_because(
                            Constraint::OwnershipIs(var, OwnedType::Owned),
                            origin(
                                "OWN-RETURNED",
                                format!("a field of `{}` is returned (partial move)", name),
                                &value.location(),
                            ),
                        );
                    }
                }
            }
        }
    }

    fn finish(self) -> FunctionConstraints {
        FunctionConstraints {
            function_name: ir_function_name_from_decl(
                &self.analyzed.decl.name,
                self.analyzed.decl.parent_type.as_deref(),
            ),
            constraints: self.cs,
            var_map: ConstraintVarMap {
                params: self.param_vars,
                return_var: self.return_var,
                locals: self.local_vars,
            },
            call_targets: self.call_targets,
            taint_constraints: self.taint_constraints,
            single_binding_locals: self.bind_counts.iter().filter(|(_, c)| **c == 1).map(|(n, _)| n.clone()).collect(),
            binding_vars: self.binding_vars,
            unmodelled: self.numeric_unmodelled,
            literal_vars: self.literal_vars,
            index_sources: self.index_sources,
            index_uses: self.index_uses,
            element_stores: self.element_stores,
            index_use_keys: self.index_use_keys,
            ident_uses: self.ident_uses,
            execution_constraints: self.execution_constraints,
        }
    }
}

/// Generate constraints from an analyzed function via full AST walk.
pub fn generate_constraints(
    analyzed: &AnalyzedFunction<'_>,
    registry: Option<&SignatureRegistry>,
) -> FunctionConstraints {
    generate_constraints_with_fields(analyzed, registry, None)
}

/// Like [`generate_constraints`], with struct field types so field-method
/// receivers resolve to the field type (`Writer`) not the outer param (`AppDeps`).
pub fn generate_constraints_with_fields(
    analyzed: &AnalyzedFunction<'_>,
    registry: Option<&SignatureRegistry>,
    struct_field_types: Option<&HashMap<String, HashMap<String, Type>>>,
) -> FunctionConstraints {
    generate_constraints_typed(analyzed, registry, struct_field_types, None)
}

/// Like [`generate_constraints_with_fields`], with the typed Rust core surface (option C stage C1) that types
/// core-type method arguments and results.
pub fn generate_constraints_typed(
    analyzed: &AnalyzedFunction<'_>,
    registry: Option<&SignatureRegistry>,
    struct_field_types: Option<&HashMap<String, HashMap<String, Type>>>,
    core_surface: Option<&crate::typing::core_surface::CoreSurface>,
) -> FunctionConstraints {
    let mut walker = AstConstraintWalker::new(analyzed, registry, struct_field_types);
    walker.core_surface = core_surface;
    walker.walk_body();
    walker.emit_return_field_consumption_constraints();
    walker.emit_clone_constraints();
    walker.emit_owned_for_unused_pub_text_formals();
    walker.emit_mutation_constraints();
    walker.finish()
}

/// Runtime-std callee path (`json::to_string`): its method-index homonyms must not be guessed.
fn callee_path_is_runtime_std(qualified: &str) -> bool {
    crate::codegen::rust::stdlib_method_traits::callee_path_is_runtime_std(qualified)
}

fn is_arithmetic_op(op: &BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod
    )
}

fn is_comparison_op(op: &BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
    )
}

fn is_logical_op(op: &BinaryOp) -> bool {
    matches!(op, BinaryOp::And | BinaryOp::Or)
}

fn is_bitwise_op(op: &BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::BitAnd | BinaryOp::BitOr | BinaryOp::BitXor | BinaryOp::Shl | BinaryOp::Shr
    )
}

/// Generate constraints for a batch of analyzed functions.
pub fn generate_module_constraints(
    analyzed: &[AnalyzedFunction<'_>],
    registry: Option<&SignatureRegistry>,
) -> Vec<FunctionConstraints> {
    analyzed
        .iter()
        .map(|af| generate_constraints(af, registry))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::constraints::Constraint;

    fn count_constraints(fc: &FunctionConstraints, pred: impl Fn(&Constraint) -> bool) -> usize {
        fc.constraints.iter().filter(|c| pred(c)).count()
    }

    fn analyze_source(source: &str) -> Vec<crate::analyzer::AnalyzedFunction<'static>> {
        let mut lexer = crate::lexer::Lexer::new(source);
        let tokens = lexer.tokenize_with_locations();
        // Leak the parser and the program: the analyzed functions borrow both for 'static
        // (dropping `program` here was a use-after-free that segfaulted the tests below).
        let parser = Box::leak(Box::new(crate::parser::Parser::new(tokens)));
        let program = Box::leak(Box::new(parser.parse().expect("parse")));
        let mut analyzer = crate::analyzer::Analyzer::new();
        let (analyzed, _, _) = analyzer.analyze_program(&program).expect("analyze");
        analyzed
    }

    #[test]
    fn test_empty_function_produces_return_var() {
        let analyzed = analyze_source("pub fn empty() {}");
        let fc = generate_constraints(&analyzed[0], None);

        assert_eq!(fc.function_name, "empty");
        assert!(fc.var_map.params.is_empty());
        let has_unit =
            count_constraints(&fc, |c| matches!(c, Constraint::TypeIs(_, BaseType::Unit)));
        assert!(has_unit >= 1, "should have TypeIs(Unit) for return");
    }

    #[test]
    fn test_typed_params_emit_type_constraints() {
        let analyzed = analyze_source("pub fn add(x: i32, y: f64) -> i32 { x }");
        let fc = generate_constraints(&analyzed[0], None);

        assert_eq!(fc.var_map.params.len(), 2);

        let has_i32 = count_constraints(&fc, |c| matches!(c, Constraint::TypeIs(_, BaseType::I32)));
        let has_f64 = count_constraints(&fc, |c| matches!(c, Constraint::TypeIs(_, BaseType::F64)));
        assert!(has_i32 >= 1, "should have TypeIs(I32) for x and return");
        assert!(has_f64 >= 1, "should have TypeIs(F64) for y");

        let has_is_integer = count_constraints(&fc, |c| matches!(c, Constraint::IsInteger(_)));
        let has_is_float = count_constraints(&fc, |c| matches!(c, Constraint::IsFloat(_)));
        assert!(has_is_integer >= 1, "should have IsInteger constraints");
        assert!(has_is_float >= 1, "should have IsFloat constraints");
    }

    #[test]
    fn test_ownership_constraints_emitted() {
        let source = r#"
struct Point { x: f64, y: f64 }
pub fn mutate(p: Point) {
    p.x = 1.0
}
"#;
        let analyzed = analyze_source(source);
        let mutate_fn = analyzed.iter().find(|f| f.decl.name == "mutate").unwrap();
        let fc = generate_constraints(mutate_fn, None);

        let has_ownership = count_constraints(&fc, |c| matches!(c, Constraint::OwnershipIs(..)));
        assert!(
            has_ownership >= 1,
            "should have OwnershipIs constraints for params + return"
        );
    }

    #[test]
    fn test_module_constraints_batch() {
        let analyzed = analyze_source(
            r#"
pub fn a() -> i32 { 1 }
pub fn b(x: string) {}
"#,
        );
        let all = generate_module_constraints(&analyzed, None);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].function_name, "a");
        assert_eq!(all[1].function_name, "b");
    }

    // ---- Phase 1A: New AST-walking tests ----

    #[test]
    fn test_literal_type_inference() {
        let analyzed = analyze_source("pub fn lit() -> i32 { 42 }");
        let fc = generate_constraints(&analyzed[0], None);

        // The literal is a soft integer class unified with the declared return type (NUM-PROPAGATE):
        // it resolves to i32, not to the `int` default.
        let result = crate::ir::solver::Solver::new(&fc.constraints).solve(&fc.constraints);
        let ret = fc.var_map.return_var.0 as usize;
        assert_eq!(result.types[ret], Some(BaseType::I32));
        assert!(
            result.types.iter().filter(|t| **t == Some(BaseType::I32)).count() >= 2,
            "the tail literal 42 must resolve to the declared i32"
        );
        // An unconstrained literal resolves to int (i64) (ADR-0015).
        let analyzed = analyze_source("pub fn lit2() { let x = 42 }");
        let fc = generate_constraints(&analyzed[0], None);
        let result = crate::ir::solver::Solver::new(&fc.constraints).solve(&fc.constraints);
        let x = fc.var_map.locals["x"].0 as usize;
        assert_eq!(result.types[x], Some(BaseType::I64));
    }

    #[test]
    fn test_assignment_emits_type_equals() {
        let source = r#"
pub fn assign() {
    let x: i32 = 10
    let y = x
}
"#;
        let analyzed = analyze_source(source);
        let fc = generate_constraints(&analyzed[0], None);

        let has_type_equals = count_constraints(&fc, |c| matches!(c, Constraint::TypeEquals(..)));
        assert!(
            has_type_equals >= 1,
            "should have TypeEquals for let bindings"
        );
    }

    #[test]
    fn test_return_emits_type_equals() {
        let source = "pub fn ret() -> i32 { return 42 }";
        let analyzed = analyze_source(source);
        let fc = generate_constraints(&analyzed[0], None);

        let has_type_equals = count_constraints(&fc, |c| matches!(c, Constraint::TypeEquals(..)));
        assert!(
            has_type_equals >= 1,
            "return statement should emit TypeEquals linking return var to value"
        );
    }

    #[test]
    fn test_binary_arithmetic_emits_numeric_constraints() {
        let source = "pub fn math(x: i32, y: i32) -> i32 { x + y }";
        let analyzed = analyze_source(source);
        let fc = generate_constraints(&analyzed[0], None);

        let numeric_count = count_constraints(&fc, |c| matches!(c, Constraint::IsNumeric(_)));
        assert!(
            numeric_count >= 2,
            "binary arithmetic should emit IsNumeric for both operands (got {})",
            numeric_count
        );
    }

    #[test]
    fn test_comparison_emits_bool_result() {
        let source = "pub fn cmp(x: i32, y: i32) -> bool { x > y }";
        let analyzed = analyze_source(source);
        let fc = generate_constraints(&analyzed[0], None);

        let bool_count =
            count_constraints(&fc, |c| matches!(c, Constraint::TypeIs(_, BaseType::Bool)));
        assert!(
            bool_count >= 1,
            "comparison should emit TypeIs(Bool) for the result"
        );
    }

    #[test]
    fn test_if_condition_must_be_bool() {
        let source = r#"
pub fn check(x: i32) -> i32 {
    if x > 0 {
        return 1
    }
    0
}
"#;
        let analyzed = analyze_source(source);
        let fc = generate_constraints(&analyzed[0], None);

        let bool_count =
            count_constraints(&fc, |c| matches!(c, Constraint::TypeIs(_, BaseType::Bool)));
        assert!(bool_count >= 1, "if condition should emit TypeIs(Bool)");
    }

    #[test]
    fn test_field_mutation_emits_mutref() {
        let source = r#"
struct Point { x: f64, y: f64 }
pub fn set_x(p: Point) {
    p.x = 1.0
}
"#;
        let analyzed = analyze_source(source);
        let set_fn = analyzed.iter().find(|f| f.decl.name == "set_x").unwrap();
        let fc = generate_constraints(set_fn, None);

        let mut_ref_count = count_constraints(&fc, |c| {
            matches!(c, Constraint::OwnershipIs(_, OwnedType::MutRef(_)))
        });
        assert!(
            mut_ref_count >= 1,
            "field mutation should emit MutRef constraint on receiver"
        );
    }

    #[test]
    fn test_mut_self_method_on_param_emits_mutref() {
        let source = r#"
pub struct Counter {
    value: i32,
}
impl Counter {
    pub fn increment(self) {
        self.value = self.value + 1
    }
}
pub fn bump(mut c: Counter) {
    c.increment()
}
"#;
        let mut lexer = crate::lexer::Lexer::new(source);
        let tokens = lexer.tokenize_with_locations();
        let parser = Box::leak(Box::new(crate::parser::Parser::new(tokens)));
        let program = Box::leak(Box::new(parser.parse().expect("parse")));
        let mut analyzer = crate::analyzer::Analyzer::new();
        let (analyzed, registry, _) = analyzer.analyze_program(&program).expect("analyze");
        let bump = analyzed.iter().find(|f| f.decl.name == "bump").unwrap();
        let fc = generate_constraints(bump, Some(&registry));

        let mut_ref_count = count_constraints(&fc, |c| {
            matches!(c, Constraint::OwnershipIs(_, OwnedType::MutRef(_)))
        });
        assert!(
            mut_ref_count >= 1,
            "c.increment() (&mut self) must emit MutRef on param c via Counter::increment signature"
        );
    }

    #[test]
    fn test_string_literal_emits_string_type() {
        let source = r#"pub fn greet() -> string { "hello" }"#;
        let analyzed = analyze_source(source);
        let fc = generate_constraints(&analyzed[0], None);

        let string_count = count_constraints(&fc, |c| {
            matches!(c, Constraint::TypeIs(_, BaseType::String))
        });
        assert!(
            string_count >= 1,
            "string literal should emit TypeIs(String)"
        );
    }

    #[test]
    fn test_while_loop_condition_bool() {
        let source = r#"
pub fn loop_fn() {
    let mut i: i32 = 0
    while i < 10 {
        i = i + 1
    }
}
"#;
        let analyzed = analyze_source(source);
        let fc = generate_constraints(&analyzed[0], None);

        let bool_count =
            count_constraints(&fc, |c| matches!(c, Constraint::TypeIs(_, BaseType::Bool)));
        assert!(bool_count >= 1, "while condition should emit TypeIs(Bool)");
    }

    #[test]
    fn test_array_elements_unified() {
        let source = r#"
pub fn arr() {
    let xs = [1, 2, 3]
}
"#;
        let analyzed = analyze_source(source);
        let fc = generate_constraints(&analyzed[0], None);

        let parts = count_constraints(&fc, |c| matches!(c, Constraint::HasPart(_, crate::ir::constraints::Part::Elem, _)));
        assert_eq!(parts, 3, "each array element is the array's element part");
    }

    #[test]
    fn test_cast_emits_target_type() {
        let source = "pub fn cast_fn(x: i32) -> f64 { x as f64 }";
        let analyzed = analyze_source(source);
        let fc = generate_constraints(&analyzed[0], None);

        let f64_count =
            count_constraints(&fc, |c| matches!(c, Constraint::TypeIs(_, BaseType::F64)));
        assert!(f64_count >= 1, "cast should emit TypeIs for target type");
    }

    #[test]
    fn test_locals_tracked_in_var_map() {
        let source = r#"
pub fn locals() {
    let x = 1
    let y = 2
    let z = x
}
"#;
        let analyzed = analyze_source(source);
        let fc = generate_constraints(&analyzed[0], None);

        assert!(
            !fc.var_map.locals.is_empty(),
            "locals should be tracked in the var map"
        );
    }

    #[test]
    fn readonly_field_method_does_not_mutref_outer_param() {
        let source = r#"
pub struct Writer {
    pub tag: string,
}
impl Writer {
    fn append(self, line: string) -> string {
        self.tag + ":" + line
    }
}
pub struct AppDeps {
    pub writer: Writer,
}
pub fn post_journal_entry(deps: AppDeps, tenant_slug: string, draft: string) -> string {
    deps.writer.append(tenant_slug + ":" + draft)
}
"#;
        let mut lexer = crate::lexer::Lexer::new(source);
        let tokens = lexer.tokenize_with_locations();
        let parser = Box::leak(Box::new(crate::parser::Parser::new(tokens)));
        let program = Box::leak(Box::new(parser.parse().expect("parse")));
        let mut analyzer = crate::analyzer::Analyzer::new();
        let (analyzed, registry, _) = analyzer.analyze_program(&program).expect("analyze");
        let post = analyzed
            .iter()
            .find(|f| f.decl.name == "post_journal_entry")
            .unwrap();
        assert_eq!(
            post.inferred_ownership.get("deps"),
            Some(&crate::analyzer::OwnershipMode::Owned),
            "readonly Writer::append on AppDeps port must keep owned facade, not borrow"
        );
        let fc = generate_constraints_with_fields(
            post,
            Some(&registry),
            Some(analyzer.global_struct_field_types()),
        );
        let deps_var = *fc.var_map.params.get("deps").expect("deps param var");
        let mutref_on_deps = fc.constraints.iter().any(|c| {
            matches!(
                c,
                Constraint::OwnershipIs(v, OwnedType::MutRef(_)) if *v == deps_var
            )
        });
        assert!(
            !mutref_on_deps,
            "readonly field method Writer::append must not MutRef outer AppDeps param"
        );
    }

    #[test]
    fn mut_self_field_method_does_mutref_outer_param() {
        let source = r#"
pub struct Writer {
    pub tag: string,
}
impl Writer {
    fn set_tag(self, line: string) {
        self.tag = line
    }
}
pub struct AppDeps {
    pub writer: Writer,
}
pub fn stamp(deps: AppDeps, line: string) {
    deps.writer.set_tag(line)
}
"#;
        let mut lexer = crate::lexer::Lexer::new(source);
        let tokens = lexer.tokenize_with_locations();
        let parser = Box::leak(Box::new(crate::parser::Parser::new(tokens)));
        let program = Box::leak(Box::new(parser.parse().expect("parse")));
        let mut analyzer = crate::analyzer::Analyzer::new();
        let (analyzed, registry, _) = analyzer.analyze_program(&program).expect("analyze");
        let stamp = analyzed.iter().find(|f| f.decl.name == "stamp").unwrap();
        let fc = generate_constraints_with_fields(
            stamp,
            Some(&registry),
            Some(analyzer.global_struct_field_types()),
        );
        let deps_var = *fc.var_map.params.get("deps").expect("deps param var");
        let mutref_on_deps = fc.constraints.iter().any(|c| {
            matches!(
                c,
                Constraint::OwnershipIs(v, OwnedType::MutRef(_)) if *v == deps_var
            )
        });
        assert!(
            mutref_on_deps,
            "Writer::set_tag (&mut self) through deps.writer must MutRef outer AppDeps"
        );
    }
}
