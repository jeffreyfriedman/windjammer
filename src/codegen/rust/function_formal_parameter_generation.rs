//! Formal parameter list emission (excluding implicit `self` receiver).

use std::collections::HashSet;
use std::ops::ControlFlow::{self, Break, Continue};

use crate::analyzer::*;
use crate::parser::*;

use super::CodeGenerator;

mod demotion;
mod early_formals;
mod emitted_formal;
mod mode_types;
mod ownership_hints;
mod ownership_mode;
mod text_formals;

/// One rule of the formal decision: `Break` carries the finished formal, `Continue` goes on to the next rule.
type Step<T = ()> = ControlFlow<String, T>;

/// The parameter a formal is printed for, and the function it belongs to.
#[derive(Clone, Copy)]
struct FormalSite<'a, 'ast> {
    param: &'a Parameter<'ast>,
    param_idx: usize,
    func: &'a FunctionDecl<'ast>,
    analyzed: &'a AnalyzedFunction<'ast>,
    needs_lifetime: bool,
    unused_params: &'a HashSet<String>,
}

/// What storing the parameter in an owned payload asks of the formal.
#[derive(Clone, Copy)]
struct PayloadFacts {
    moves_via_struct_init: bool,
    vec_store_borrow_ok: bool,
    payload_forces_owned: bool,
    runtime_wj_owned_keep_owned: bool,
    vec_discard_only_keeps_owned: bool,
}

/// What the body does with the parameter, as far as a demotion to a borrow depends on it.
#[derive(Clone, Copy)]
struct DemotionFacts<'a> {
    inferred_type: &'a Type,
    is_owned_string_decl: bool,
    converged_analyzer_borrow: bool,
    field_move_forces_owned: bool,
    multiparam_store_keeps_owned: bool,
    tuple_discard_keeps_owned: bool,
    map_key_borrow_forward: bool,
    field_proj_readonly: bool,
}

/// What keeps the formal owned against a demotion.
#[derive(Clone, Copy)]
struct KeepOwnedFacts {
    borrow_delegation: bool,
    multi_stmt_shared_borrow_ok: bool,
    /// Payload stores, less the ones a borrowed delegation covers.
    payload_forces_owned: bool,
    asref_runtime_keep_owned: bool,
    analyzer_or_ir_owned: bool,
}

/// The facts the ownership hints and modes read, once the demotion rules have passed.
#[derive(Clone, Copy)]
struct FormalFacts<'a> {
    payload_stored: bool,
    moves_via_struct_init: bool,
    vec_store_borrow_ok: bool,
    payload_forces_owned: bool,
    cross_module_borrow_keep_owned: bool,
    converged_analyzer_borrow: bool,
    field_proj_readonly: bool,
    borrow_delegation: bool,
    asref_runtime_keep_owned: bool,
    trait_impl_owned_string: bool,
    formal_type: &'a Type,
}

/// The registry's ownership of the parameter, and whether it is a stale engine stub.
#[derive(Clone, Copy)]
struct RegistryFacts {
    registry_ownership: Option<OwnershipMode>,
    registry_stale_engine_owned: bool,
}

/// The keep-owned contract, and the borrows that can overrule it.
#[derive(Clone, Copy)]
struct ContractFacts {
    discard_keep_owned: bool,
    ir_borrow: Option<OwnershipMode>,
    shared_forward: bool,
    keep_owned_contract: bool,
}

impl<'ast> CodeGenerator<'ast> {
    pub(in crate::codegen::rust) fn compute_unused_formal_parameter_names(
        &self,
        func: &FunctionDecl<'ast>,
    ) -> HashSet<String> {
        let body_refs: Vec<&Statement> = func.body.to_vec();
        func.parameters
            .iter()
            .filter(|p| p.name != "self")
            .filter(|p| {
                let used_in_body = Self::variable_used_in_statements(&body_refs, &p.name);
                let used_in_decorators = func.decorators.iter().any(|d| {
                    d.arguments
                        .iter()
                        .any(|(_, expr)| Self::variable_used_in_expression(expr, &p.name))
                });
                !used_in_body && !used_in_decorators
            })
            .map(|p| p.name.clone())
            .collect()
    }

    pub(in crate::codegen::rust) fn refresh_unused_let_bindings_for_function_body(
        &mut self,
        body: &[&'ast Statement<'ast>],
    ) {
        // TDD FIX: Pre-compute unused let bindings and for-loop variables.
        // Like unused params, these get prefixed with `_` in the generated Rust.
        self.unused_let_bindings.clear();
        Self::find_unused_bindings(body, &mut self.unused_let_bindings);
    }

    /// E0053: trait impl non-`self` formals stay owned (match trait AST), never `&mut T`.
    /// E0596: owned bindings still need `mut` when the body mutates them.
    fn format_trait_impl_owned_formal(
        &self,
        param: &Parameter,
        analyzed: &AnalyzedFunction<'ast>,
    ) -> String {
        let type_str = self.std_comparison_formal_type(self.type_to_rust(&param.type_));
        let auto_needs_mut = !param.is_mutable
            && (self.variable_needs_mut(&param.name)
                || analyzed.mutated_parameters.contains(&param.name)
                || analyzed.field_mutated_parameters.contains(&param.name));
        let mut_prefix = if param.is_mutable || auto_needs_mut {
            "mut "
        } else {
            ""
        };
        format!("{mut_prefix}{}: {type_str}", param.name)
    }

    pub(in crate::codegen::rust) fn collect_additional_formal_parameter_strings(
        &mut self,
        analyzed: &AnalyzedFunction<'ast>,
        func: &FunctionDecl<'ast>,
        needs_lifetime: bool,
        unused_params: &HashSet<String>,
    ) -> Vec<String> {
        func.parameters
            .iter()
            .enumerate()
            .map(|(param_idx, param)| {
                let site = FormalSite {
                    param,
                    param_idx,
                    func,
                    analyzed,
                    needs_lifetime,
                    unused_params,
                };
                match self.decide_formal(site) {
                    Break(formal) | Continue(formal) => formal,
                }
            })
            .collect()
    }

    /// Runs the rules in order. The first rule that decides breaks with the formal; the rest build its type.
    fn decide_formal(&mut self, site: FormalSite<'_, 'ast>) -> Step<String> {
        let FormalSite {
            param,
            func,
            analyzed,
            unused_params,
            ..
        } = site;
        if let Some(formal) = self
            .ir_decided_formal(param, analyzed, unused_params)
            .or_else(|| self.declared_mut_copy_formal(param, func))
        {
            return Break(formal);
        }
        self.formal_kept_owned_by_source(site)?;
        self.pure_forwarder_borrowed_formal(site)?;
        self.registry_demoted_formal(site)?;
        let payload_stored = self.param_stored_in_owned_payload(func.body.as_slice(), &param.name);
        self.early_into_string_formal(site, payload_stored)?;
        let payload = self.payload_facts(site, payload_stored);
        let PayloadFacts {
            payload_forces_owned,
            vec_discard_only_keeps_owned,
            ..
        } = payload;
        self.readonly_vec_formal(site, payload)?;
        let cross_module_borrow_keep_owned =
            self.readonly_aggregate_formal(site, payload_forces_owned)?;
        self.map_key_or_loop_read_formal(site, payload_forces_owned)?;
        let demotion = self.demotion_facts(site, payload_forces_owned)?;
        self.readonly_text_formal(site, payload_stored)?;
        self.forwarded_text_formal(site)?;
        self.compared_or_built_text_formal(site, payload_stored)?;
        self.text_returning_helper_formal(site, payload_stored)?;
        let keep = self.keep_owned_facts(
            site,
            payload_stored,
            payload,
            demotion,
            cross_module_borrow_keep_owned,
        );
        self.inferred_borrow_formal(site, payload, demotion, keep)?;
        let formal_type = self.source_or_inferred_type(
            site,
            payload,
            demotion,
            keep,
            cross_module_borrow_keep_owned,
        );
        let DemotionFacts {
            is_owned_string_decl,
            ..
        } = demotion;
        let trait_impl_owned_string =
            self.in_trait_impl && param.name != "self" && is_owned_string_decl;

        // PHASE 9 OPTIMIZATION: Check if this parameter should use Cow<'_, T>
        if self.cow_optimizations.contains(&param.name) {
            let base_type = self.type_to_rust(formal_type);
            // For String types, use Cow<'_, str>
            let cow_type = if base_type == "String" {
                "Cow<'_, str>".to_string()
            } else {
                format!("Cow<'_, {}>", base_type)
            };
            return Break(format!("{}: {}", param.name, cow_type));
        }

        let facts = FormalFacts {
            payload_stored,
            moves_via_struct_init: payload.moves_via_struct_init,
            vec_store_borrow_ok: payload.vec_store_borrow_ok,
            payload_forces_owned: keep.payload_forces_owned,
            cross_module_borrow_keep_owned,
            converged_analyzer_borrow: demotion.converged_analyzer_borrow,
            field_proj_readonly: demotion.field_proj_readonly,
            borrow_delegation: keep.borrow_delegation,
            asref_runtime_keep_owned: keep.asref_runtime_keep_owned,
            trait_impl_owned_string,
            formal_type,
        };
        // Self-delegation fallback: if the fixed-point pre-pass recorded this
        // method as MutBorrowed (via transitive delegation), use &mut self.

        // Handle explicit ownership hints (self, &self, &mut self)
        let mut type_str = match &param.ownership {
            OwnershipHint::Owned => return Break(self.owned_hint_formal(site, facts)),
            OwnershipHint::Ref => self.ref_hint_type(site, facts)?,
            OwnershipHint::Mut => {
                // Don't add &mut if the type is already a MutableReference
                if matches!(formal_type, Type::MutableReference(_)) {
                    self.type_to_rust(formal_type)
                } else {
                    format!("&mut {}", self.type_to_rust(formal_type))
                }
            }
            OwnershipHint::Inferred => self.inferred_hint_type(site, facts)?,
        };
        type_str = self.lifetime_and_copy_type(site, type_str);
        type_str = self.public_text_type(site, payload_stored, type_str);

        // Explicitly Copy types kept as owned (instead of &mut) still need `mut`
        // when the analyzer inferred MutBorrowed — the body mutates the value.
        let copy_mut_as_owned = self.is_type_copy(formal_type)
            && !type_str.starts_with('&')
            && self.inferred_mut_borrowed_params.contains(&param.name);

        // Copy scalar owned formals pass by value — clear stale borrow metadata.
        if self.is_type_copy(formal_type)
            && !type_str.starts_with('&')
            && crate::type_classification::is_copy_pass_by_value_formal(formal_type)
        {
            self.inferred_borrowed_params.remove(&param.name);
            self.inferred_mut_borrowed_params.remove(&param.name);
        }

        self.record_emitted_formal(site, &type_str);

        // P3.609: last-line defense — discard-only Vec stubs must emit Owned
        // even if an earlier Borrowed path set `type_str` to `&Vec<…>`.
        if vec_discard_only_keeps_owned
            && type_str.starts_with('&')
            && !type_str.starts_with("&mut ")
        {
            type_str = self.type_to_rust(&param.type_);
            self.inferred_borrowed_params.remove(&param.name);
            self.emitted_rust_ref_formals.remove(&param.name);
        }

        Continue(self.bound_formal(site, type_str, copy_mut_as_owned))
    }

    /// ADR-0001: when the IR solver decided a non-Copy, non-text parameter is owned, the formal is
    /// owned. The body-walking heuristics below can only demote it to a borrow, which is wrong for
    /// values the body moves (stored in a field, returned, passed to a consuming sink).
    fn formal_from_ir_owned(
        &mut self,
        param: &crate::parser::Parameter<'ast>,
        param_idx: usize,
        func: &FunctionDecl<'ast>,
        unused_params: &HashSet<String>,
    ) -> Option<String> {
        use crate::analyzer::OwnershipMode;
        if param.name == "self"
            || param.pattern.is_some()
            || matches!(&param.type_, Type::Reference(_) | Type::MutableReference(_))
            || (self.is_type_copy(&param.type_)
                && !crate::codegen::rust::string_utilities::param_is_owned_string_type(
                    &param.type_,
                ))
            || self.ir_param_ownership_definitive(&param.name) != Some(OwnershipMode::Owned)
        {
            return None;
        }
        // Text keeps the `impl Into<String>` builder formal where it applies; otherwise IR-owned is `String`.
        // Pub free-fn text formals are registry-seeded Owned (multipass ABI lock) unless the param flows
        // as a value into a `let`; that seed is not a solver decision, so the body-based demotion stays.
        if crate::codegen::rust::string_utilities::param_is_owned_string_type(&param.type_)
            && (!self.ir_param_owned_by_solver(&param.name)
                || (func.is_pub
                    && func.parent_type.is_none()
                    && !crate::analyzer::Analyzer::param_is_branch_value_of_let(
                        &param.name,
                        &func.body,
                    ))
                || self.param_should_emit_into_string_formal(func, param, true)
                || self.param_should_emit_into_string_formal(func, param, false))
        {
            return None;
        }
        self.inferred_borrowed_params.remove(&param.name);
        self.inferred_mut_borrowed_params.remove(&param.name);
        self.emitted_rust_ref_formals.remove(&param.name);
        self.str_ref_optimized_params.remove(&param.name);
        let user_arg_idx = func
            .parameters
            .iter()
            .filter(|p| p.name != "self")
            .position(|p| p.name == param.name)
            .unwrap_or(param_idx);
        self.current_fn_emitted_mut_arg_indices
            .remove(&user_arg_idx);
        let mut_prefix = if param.is_mutable || self.variable_needs_mut(&param.name) {
            "mut "
        } else {
            ""
        };
        let name = if unused_params.contains(&param.name) && !func.is_pub {
            format!("_{}", param.name)
        } else {
            param.name.clone()
        };
        Some(format!(
            "{mut_prefix}{name}: {}",
            self.type_to_rust(&param.type_)
        ))
    }

    /// Pub builder/setter formals that store owned WJ `string` into a custom return payload.
    fn param_should_emit_into_string_formal(
        &self,
        func: &FunctionDecl<'_>,
        param: &crate::parser::Parameter,
        payload_stored: bool,
    ) -> bool {
        use crate::parser::Type;

        if param.name == "self" || self.in_trait_impl || !func.is_pub {
            return false;
        }
        if self.param_pub_free_string_builder_forward(func, param) {
            return true;
        }
        if param.pins_string_ref() {
            return false;
        }
        if !crate::codegen::rust::string_utilities::param_is_owned_string_type(&param.type_) {
            return false;
        }
        let has_self_receiver = func.parameters.iter().any(|p| p.name == "self");
        if !payload_stored {
            // Free-fn Into without payload is owned via
            // `param_pub_free_string_builder_forward` at the call site — do not treat
            // any call-arg forward as Into (notes-api `handle_request(method)` →
            // `handle(method: &str)` must stay `String`/`&str`, not Into).
            // P3.589: text `self.field = param` intentionally skips payload_stored so
            // `&str` demotion can coexist with `.contains(query)`. Pub Self-returning
            // builders (`StatusChip::label`) still need `impl Into<String>` for Rust
            // `&str` literal call sites (windjammer-ui).
            if has_self_receiver
                && self.in_impl_block
                && self
                    .param_assigned_bare_to_self_or_local_field(func.body.as_slice(), &param.name)
                && !Self::param_used_in_binary_comparison(&param.name, &func.body)
                && func.return_type.as_ref().is_some_and(|t| {
                    matches!(
                        t,
                        Type::Custom(name) if self
                            .current_struct_name
                            .as_deref()
                            .is_some_and(|sn| sn == name.as_str())
                    )
                })
            {
                return true;
            }
            return false;
        }
        // `impl Into<String>` is only for `self` methods
        // (builders like `StatusChip::label`). Associated constructors
        // (`ConsoleCommand::new` / `StatusChip::new` without `self`) keep concrete
        // `String` — Rust callers use `.to_string()` / `.into()` at the call site.
        if !has_self_receiver {
            return false;
        }
        // `impl Into<String>` cannot participate in `==` / ordering against `&str`
        // Keep a concrete `String` formal when the body compares the param.
        if Self::param_used_in_binary_comparison(&param.name, &func.body) {
            return false;
        }
        // P3.615: `impl Into<String>` + `.into()` moves the formal. Reused params
        // (`check_rate(client_key)` then `RequestLogEntry { client_key }`) must stay
        // concrete `String` so call sites do not emit `client_key.into()` before the
        // second use (proxy `complete_proxy` E0382).
        if Self::count_param_identifier_uses(&param.name, &func.body) >= 2 {
            return false;
        }
        // Enum variant payloads are concrete `String` — Into formals omit `.into()` at
        // construction sites and break ownership gates (`Shape::Named(name)`).
        if crate::analyzer::field_enum_borrow::param_consumed_by_enum_variant_ctor(
            &param.name,
            &func.body,
        ) {
            return false;
        }
        let Some(ret) = func.return_type.as_ref() else {
            return false;
        };
        match ret {
            Type::String | Type::Int | Type::Float | Type::Bool | Type::Int32 | Type::Uint => false,
            Type::Custom(name) if name == "string" || name == "String" => false,
            Type::Custom(_) => true,
            Type::Parameterized(name, _) if name != "Result" && name != "Option" => true,
            _ => false,
        }
    }

    /// Count bare `param_name` identifier occurrences in `body` (call args, lets,
    /// struct fields, returns). Used to block `impl Into<String>` when the formal
    /// would be moved more than once (P3.615); a use inside a loop body counts twice (it repeats).
    fn count_param_identifier_uses(param_name: &str, body: &[&Statement<'_>]) -> usize {
        fn count_expr(expr: &Expression<'_>, param_name: &str) -> usize {
            match expr {
                Expression::Identifier { name, .. } if name == param_name => 1,
                Expression::Binary { left, right, .. } => {
                    count_expr(left, param_name) + count_expr(right, param_name)
                }
                Expression::Unary { operand, .. } => count_expr(operand, param_name),
                Expression::Call {
                    arguments,
                    function,
                    ..
                } => {
                    count_expr(function, param_name)
                        + arguments
                            .iter()
                            .map(|(_, a)| count_expr(a, param_name))
                            .sum::<usize>()
                }
                Expression::MethodCall {
                    object, arguments, ..
                } => {
                    count_expr(object, param_name)
                        + arguments
                            .iter()
                            .map(|(_, a)| count_expr(a, param_name))
                            .sum::<usize>()
                }
                Expression::FieldAccess { object, .. } | Expression::Index { object, .. } => {
                    count_expr(object, param_name)
                }
                Expression::StructLiteral { fields, .. } => {
                    fields.iter().map(|(_, e)| count_expr(e, param_name)).sum()
                }
                Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => {
                    elements.iter().map(|e| count_expr(e, param_name)).sum()
                }
                Expression::Block { statements, .. } => {
                    statements.iter().map(|s| count_stmt(s, param_name)).sum()
                }
                _ => 0,
            }
        }
        fn count_stmt(stmt: &Statement<'_>, param_name: &str) -> usize {
            match stmt {
                Statement::Expression { expr, .. }
                | Statement::Return {
                    value: Some(expr), ..
                }
                | Statement::Let { value: expr, .. }
                | Statement::Assignment { value: expr, .. } => count_expr(expr, param_name),
                Statement::If {
                    condition,
                    then_block,
                    else_block,
                    ..
                } => {
                    count_expr(condition, param_name)
                        + then_block
                            .iter()
                            .map(|s| count_stmt(s, param_name))
                            .sum::<usize>()
                        + else_block
                            .as_ref()
                            .map_or(0, |b| b.iter().map(|s| count_stmt(s, param_name)).sum())
                }
                Statement::For { iterable, body, .. }
                | Statement::While {
                    condition: iterable,
                    body,
                    ..
                } => {
                    count_expr(iterable, param_name)
                        + 2 * body
                            .iter()
                            .map(|s| count_stmt(s, param_name))
                            .sum::<usize>()
                }
                Statement::Loop { body, .. } => {
                    2 * body
                        .iter()
                        .map(|s| count_stmt(s, param_name))
                        .sum::<usize>()
                }
                Statement::Match { value, arms, .. } => {
                    count_expr(value, param_name)
                        + arms
                            .iter()
                            .map(|arm| match &arm.body {
                                Expression::Block { statements, .. } => {
                                    statements.iter().map(|s| count_stmt(s, param_name)).sum()
                                }
                                other => count_expr(other, param_name),
                            })
                            .sum::<usize>()
                }
                _ => 0,
            }
        }
        body.iter().map(|s| count_stmt(s, param_name)).sum()
    }

    /// True when `param_name` appears as the bare RHS of a field assignment
    /// (`self.label = label` / `chip.status = status`).
    fn param_assigned_bare_to_self_or_local_field(
        &self,
        body: &[&Statement<'_>],
        param_name: &str,
    ) -> bool {
        fn expr_is_field(expr: &Expression<'_>) -> bool {
            matches!(expr, Expression::FieldAccess { .. })
        }
        fn walk(stmts: &[&Statement<'_>], param_name: &str) -> bool {
            for stmt in stmts {
                match stmt {
                    Statement::Assignment { target, value, .. } => {
                        if expr_is_field(target)
                            && matches!(
                                value,
                                Expression::Identifier { name, .. } if name == param_name
                            )
                        {
                            return true;
                        }
                    }
                    Statement::If {
                        then_block,
                        else_block,
                        ..
                    } => {
                        if walk(then_block.as_slice(), param_name)
                            || else_block
                                .as_ref()
                                .is_some_and(|b| walk(b.as_slice(), param_name))
                        {
                            return true;
                        }
                    }
                    Statement::While { body, .. }
                    | Statement::Loop { body, .. }
                    | Statement::For { body, .. } => {
                        if walk(body.as_slice(), param_name) {
                            return true;
                        }
                    }
                    Statement::Match { arms, .. } => {
                        for arm in arms {
                            if let Expression::Block { statements, .. } = &arm.body {
                                if walk(statements.as_slice(), param_name) {
                                    return true;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            false
        }
        walk(body, param_name)
    }

    /// Pub free functions returning `string` that only pass a param into builder/method args
    /// (`grid(left)` → `Tile::value_html(left)`) — emit `impl Into<String>` for `&str` callers.
    ///
    // Not for borrow-only sites (`push_str(&str)`): those must stay `String`/`&str`.
    /// Not for private helpers (`check_nonempty` → `require_nonempty`): Into is a pub Rust
    /// boundary encoding; private formals that rebind via `own(field)` must stay `String` so
    /// call-site `into_string_formal_params` does not paint shadowed locals with `.into()`.
    /// Not for non-text params (`dispatch(note: Note)`): Into is string-only (P3.601).
    fn param_pub_free_string_builder_forward(
        &self,
        func: &FunctionDecl<'_>,
        param: &crate::parser::Parameter,
    ) -> bool {
        if !func.is_pub {
            return false;
        }
        if !crate::codegen::rust::string_utilities::param_is_owned_string_type(&param.type_)
            && !crate::codegen::rust::types::is_windjammer_text_type(&param.type_)
        {
            return false;
        }
        if func.parameters.iter().any(|p| p.name == "self") {
            return false;
        }
        if !func.return_type.as_ref().is_some_and(|t| {
            crate::codegen::rust::string_utilities::return_type_expects_owned_string(&Some(
                t.clone(),
            ))
        }) {
            return false;
        }
        if !self.param_only_used_as_call_argument(func.body.as_slice(), &param.name, func) {
            return false;
        }
        if Self::param_used_in_binary_comparison(&param.name, &func.body) {
            return false;
        }
        if crate::analyzer::field_enum_borrow::param_consumed_by_enum_variant_ctor(
            &param.name,
            &func.body,
        ) {
            return false;
        }
        // Signature-driven: at least one *method* forward site must expect owned String /
        // Into (`Tile::value_html`). Free-fn passthrough (`format_body` → `pretty`,
        // `twice` → `consume`) must keep concrete `String` so call sites move / clone
        // without `impl Into` + `.into()` (P3.601).
        // `key.push_str(edge_kind)` alone is Borrowed `&str` — do not emit `impl Into`.
        if !self.param_has_owning_method_call_arg_use(func.body.as_slice(), &param.name, func) {
            return false;
        }
        self.param_all_call_sites_are_method_or_call_args(func.body.as_slice(), &param.name, func)
    }

    /// Every use of `param_name` is as a direct argument in a `Call` / `MethodCall`.
    /// Nested blocks that do not mention the param are vacuous (P3.601: `render_grid`
    /// forwards into `value_html` then branches on `ok` without re-using the strings).
    fn param_all_call_sites_are_method_or_call_args(
        &self,
        body: &[&Statement<'_>],
        param_name: &str,
        func: &FunctionDecl<'_>,
    ) -> bool {
        let mut saw = false;
        self.param_call_sites_are_method_or_call_args_walk(body, param_name, func, &mut saw) && saw
    }

    fn param_call_sites_are_method_or_call_args_walk(
        &self,
        body: &[&Statement<'_>],
        param_name: &str,
        func: &FunctionDecl<'_>,
        saw: &mut bool,
    ) -> bool {
        for stmt in body {
            match stmt {
                Statement::Expression { expr, .. }
                | Statement::Return {
                    value: Some(expr), ..
                } => {
                    if !self.param_expr_only_method_call_arg_uses(expr, param_name, saw) {
                        return false;
                    }
                }
                Statement::Let { value, .. } => {
                    if !self.param_expr_only_method_call_arg_uses(value, param_name, saw) {
                        return false;
                    }
                }
                Statement::If {
                    then_block,
                    else_block,
                    ..
                } => {
                    if !self.param_call_sites_are_method_or_call_args_walk(
                        then_block.as_slice(),
                        param_name,
                        func,
                        saw,
                    ) {
                        return false;
                    }
                    if let Some(b) = else_block {
                        if !self.param_call_sites_are_method_or_call_args_walk(
                            b.as_slice(),
                            param_name,
                            func,
                            saw,
                        ) {
                            return false;
                        }
                    }
                }
                _ => {}
            }
        }
        true
    }

    fn param_expr_only_method_call_arg_uses(
        &self,
        expr: &Expression<'_>,
        param_name: &str,
        saw: &mut bool,
    ) -> bool {
        match expr {
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                if self.expression_mentions_param(function, param_name) {
                    return false;
                }
                for (_, arg) in arguments {
                    if matches!(arg, Expression::Identifier { name, .. } if name == param_name) {
                        *saw = true;
                    } else if !self.param_expr_only_method_call_arg_uses(arg, param_name, saw) {
                        return false;
                    }
                }
                true
            }
            Expression::MethodCall {
                object, arguments, ..
            } => {
                if !self.param_expr_only_method_call_arg_uses(object, param_name, saw) {
                    return false;
                }
                for (_, arg) in arguments {
                    if matches!(arg, Expression::Identifier { name, .. } if name == param_name) {
                        *saw = true;
                    } else if !self.param_expr_only_method_call_arg_uses(arg, param_name, saw) {
                        return false;
                    }
                }
                true
            }
            Expression::Identifier { name, .. } if name == param_name => false,
            _ => !self.expression_mentions_param(expr, param_name),
        }
    }

    fn expression_mentions_param(&self, expr: &Expression<'_>, param_name: &str) -> bool {
        match expr {
            Expression::Identifier { name, .. } => name == param_name,
            Expression::FieldAccess { object, .. } | Expression::Index { object, .. } => {
                self.expression_mentions_param(object, param_name)
            }
            Expression::Unary { operand, .. } => {
                self.expression_mentions_param(operand, param_name)
            }
            Expression::Binary { left, right, .. } => {
                self.expression_mentions_param(left, param_name)
                    || self.expression_mentions_param(right, param_name)
            }
            Expression::Call {
                function,
                arguments,
                ..
            } => {
                self.expression_mentions_param(function, param_name)
                    || arguments
                        .iter()
                        .any(|(_, a)| self.expression_mentions_param(a, param_name))
            }
            Expression::MethodCall {
                object, arguments, ..
            } => {
                self.expression_mentions_param(object, param_name)
                    || arguments
                        .iter()
                        .any(|(_, a)| self.expression_mentions_param(a, param_name))
            }
            Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => elements
                .iter()
                .any(|e| self.expression_mentions_param(e, param_name)),
            Expression::StructLiteral { fields, .. } => fields
                .iter()
                .any(|(_, v)| self.expression_mentions_param(v, param_name)),
            _ => false,
        }
    }

    /// True when `param` appears as an operand of `==` / `!=` / ordering in `body`.
    fn param_used_in_binary_comparison(param: &str, body: &[&Statement<'_>]) -> bool {
        fn expr_compares(param: &str, expr: &Expression<'_>) -> bool {
            match expr {
                Expression::Binary {
                    left, op, right, ..
                } => {
                    let is_cmp = matches!(
                        op,
                        BinaryOp::Eq
                            | BinaryOp::Ne
                            | BinaryOp::Lt
                            | BinaryOp::Le
                            | BinaryOp::Gt
                            | BinaryOp::Ge
                    );
                    if is_cmp {
                        let left_is = matches!(
                            *left,
                            Expression::Identifier { name, .. } if name == param
                        );
                        let right_is = matches!(
                            *right,
                            Expression::Identifier { name, .. } if name == param
                        );
                        if left_is || right_is {
                            return true;
                        }
                    }
                    expr_compares(param, left) || expr_compares(param, right)
                }
                Expression::Unary { operand, .. }
                | Expression::TryOp { expr: operand, .. }
                | Expression::Await { expr: operand, .. }
                | Expression::AsyncCall { expr: operand, .. }
                | Expression::SpawnCall { expr: operand, .. }
                | Expression::Cast { expr: operand, .. }
                | Expression::Closure { body: operand, .. } => expr_compares(param, operand),
                Expression::Call {
                    function,
                    arguments,
                    ..
                } => {
                    expr_compares(param, function)
                        || arguments.iter().any(|(_, a)| expr_compares(param, a))
                }
                Expression::MethodCall {
                    object, arguments, ..
                } => {
                    expr_compares(param, object)
                        || arguments.iter().any(|(_, a)| expr_compares(param, a))
                }
                Expression::FieldAccess { object, .. } => expr_compares(param, object),
                Expression::Index { object, index, .. } => {
                    expr_compares(param, object) || expr_compares(param, index)
                }
                Expression::StructLiteral { fields, .. } => {
                    fields.iter().any(|(_, v)| expr_compares(param, v))
                }
                Expression::Tuple { elements, .. } | Expression::Array { elements, .. } => {
                    elements.iter().any(|e| expr_compares(param, e))
                }
                Expression::MapLiteral { pairs, .. } => pairs
                    .iter()
                    .any(|(k, v)| expr_compares(param, k) || expr_compares(param, v)),
                Expression::Range { start, end, .. } => {
                    expr_compares(param, start) || expr_compares(param, end)
                }
                Expression::Block { statements, .. } => {
                    statements.iter().any(|s| stmt_compares(param, s))
                }
                Expression::MacroInvocation { args, .. } => {
                    args.iter().any(|a| expr_compares(param, a))
                }
                Expression::Scope { body, .. } => expr_compares(param, body),
                Expression::Select { arms, .. } => arms.iter().any(|a| {
                    a.source.is_some_and(|s| expr_compares(param, s))
                        || expr_compares(param, a.body)
                }),
                Expression::Literal { .. } | Expression::Identifier { .. } => false,
            }
        }
        fn stmt_compares(param: &str, stmt: &Statement<'_>) -> bool {
            match stmt {
                Statement::Expression { expr, .. } => expr_compares(param, expr),
                Statement::Return { value: Some(e), .. }
                | Statement::Const { value: e, .. }
                | Statement::Static { value: e, .. } => expr_compares(param, e),
                Statement::Let {
                    value, else_block, ..
                } => {
                    expr_compares(param, value)
                        || else_block
                            .as_ref()
                            .is_some_and(|b| b.iter().any(|s| stmt_compares(param, s)))
                }
                Statement::Assignment { target, value, .. } => {
                    expr_compares(param, target) || expr_compares(param, value)
                }
                Statement::If {
                    condition,
                    then_block,
                    else_block,
                    ..
                } => {
                    expr_compares(param, condition)
                        || then_block.iter().any(|s| stmt_compares(param, s))
                        || else_block
                            .as_ref()
                            .is_some_and(|b| b.iter().any(|s| stmt_compares(param, s)))
                }
                Statement::While {
                    condition, body, ..
                } => {
                    expr_compares(param, condition) || body.iter().any(|s| stmt_compares(param, s))
                }
                Statement::For { iterable, body, .. } => {
                    expr_compares(param, iterable) || body.iter().any(|s| stmt_compares(param, s))
                }
                Statement::Loop { body, .. } => body.iter().any(|s| stmt_compares(param, s)),
                Statement::Match { value, arms, .. } => {
                    expr_compares(param, value)
                        || arms.iter().any(|arm| {
                            expr_compares(param, arm.body)
                                || arm.guard.as_ref().is_some_and(|g| expr_compares(param, g))
                        })
                }
                Statement::Defer { statement, .. } => stmt_compares(param, statement),
                _ => false,
            }
        }
        body.iter().any(|s| stmt_compares(param, s))
    }

    /// Whether this pub API `string` formal must stay owned `String` (P3.264 / P3.587).
    ///
    /// Read-only pub APIs (`replay_to_lsn(path)`) still demote to `&str`. Only params
    /// consumed (concat lhs, payload store, owned callee forward) keep owned formals.
    /// Pub *methods* are included (notes-api `App::handle`): free-fn-only gating left
    /// `origin: &str` while empty-lit call sites emitted `String::new()` (E0308).
    fn pub_module_api_keeps_owned_string_formal(
        &self,
        func: &FunctionDecl<'_>,
        param: &Parameter,
    ) -> bool {
        if !func.is_pub {
            return false;
        }
        if !crate::codegen::rust::types::is_windjammer_text_type(&param.type_) {
            return false;
        }
        let body = func.body.as_slice();
        // Unused pub free-fn `string` formals keep Owned: sibling APIs
        // that consume the same formal (`claim_next`) must share call-site
        // `.to_string()`. Unused pub *method* formals still demote to `&str`
        // (BehaviorTree::add_condition literal call sites).
        if !Self::variable_used_in_statements(body, &param.name) {
            return func.parent_type.is_none();
        }
        // Pub wrappers that only forward `string` into a sibling and return a
        // non-text type (`ServerResponse`) keep owned `String`. Cross-module
        // callers pass owned temps; Phase-2 `&str` refresh on the defining file
        // is not visible at those call sites in the same multipass.
        // Exclusive forwards into borrowed-text / shared-ref callees
        // (`strings::len(path)`) must still demote — owned formals force
        // multipass callers to `.clone()` reused paths (load_twice).
        if !self.function_return_is_text(func)
            && self.param_passed_as_call_argument(body, &param.name, func)
            && !self.param_only_forwards_to_borrowed_text_callees(body, &param.name, func)
            && !self.param_call_sites_expect_borrow(body, &param.name, func)
        {
            return true;
        }
        // `body + ""` into owned concat2 must keep owned formals — do not early-return
        // demote on readonly empty-append before checking owned-callee forwards.
        // P3.587: emitted-owned sibling forwards (`App::handle` → `inner(origin: String)`)
        // beat stale Borrowed / shared-ref metadata that would otherwise clear this flag.
        // Exclusive forwards into borrowed-text siblings (`set_bool` → `find_index(&str)`)
        // must not count as owned passthrough via stale same-impl AST Owned formals.
        let exclusive_borrowed_text =
            self.param_only_forwards_to_borrowed_text_callees(body, &param.name, func);
        let passed_into_owned = self.param_passed_as_call_argument(body, &param.name, func)
            && !exclusive_borrowed_text
            && (self.param_only_forwards_to_emitted_owned_callees(body, &param.name, func)
                || self.param_passes_to_wj_owned_sibling_call(body, &param.name, func)
                || (!exclusive_borrowed_text
                    && !self.param_call_sites_expect_borrow(body, &param.name, func)));
        if (self.param_has_readonly_expression_use(body, &param.name)
            || self.param_only_appears_in_formatting_macro(body, &param.name))
            && !self.param_has_owning_method_use(body, &param.name, func)
            && !self.param_stored_in_owned_payload(body, &param.name)
            && !self.param_used_as_owned_string_add_operand(body, &param.name)
            && !self.param_used_in_return_struct_string_field(body, &param.name)
            && !passed_into_owned
        {
            return false;
        }
        self.param_stored_in_owned_payload(body, &param.name)
            || self.param_has_owning_method_use(body, &param.name, func)
            || self.param_used_as_owned_string_add_operand(body, &param.name)
            || self.param_used_in_return_struct_string_field(body, &param.name)
            || passed_into_owned
    }

    /// `let _ = data` / `let _ = (data,)` on an owned `Vec` formal — stub/FFI contract.
    /// Keep Owned so call sites move `vec![…]` (P3.609 / component_storage add).
    pub(in crate::codegen::rust) fn param_is_vec_discard_only_stub(
        &self,
        func: &FunctionDecl<'_>,
        param: &Parameter,
    ) -> bool {
        if !Self::param_type_is_vec_container(&param.type_) {
            return false;
        }
        let mut saw = false;
        for stmt in func.body.as_slice() {
            match stmt {
                Statement::Let { pattern, value, .. }
                    if Self::is_discarding_let_pattern(pattern) =>
                {
                    if !Self::expression_mentions_identifier(value, &param.name) {
                        continue;
                    }
                    let ok = match value {
                        Expression::Identifier { name, .. } => name == &param.name,
                        Expression::Tuple { elements, .. } => {
                            elements.iter().any(|el| {
                                matches!(
                                    el,
                                    Expression::Identifier { name, .. } if name == &param.name
                                )
                            }) && elements.iter().all(|el| {
                                matches!(
                                    el,
                                    Expression::Identifier { name, .. } if name == &param.name
                                ) || !Self::expression_mentions_identifier(el, &param.name)
                            })
                        }
                        _ => false,
                    };
                    if !ok {
                        return false;
                    }
                    saw = true;
                }
                _ if Self::statement_mentions_identifier(stmt, &param.name) => return false,
                _ => {}
            }
        }
        saw
    }

    /// Shared guard: never demote a param that needs mutable access to shared `&T`.
    ///
    /// Owned (`mut x: T`) and MutBorrowed (`x: &mut T`) both satisfy `&mut self` callees;
    /// only shared `&T` is wrong. Driven by analyzer mutation sets + IR/analyzer ownership.
    fn param_must_not_demote_to_shared_borrow(
        &self,
        param_name: &str,
        analyzed: &AnalyzedFunction<'_>,
        ownership_hint: Option<OwnershipMode>,
    ) -> bool {
        // Phase-2 &str lowering already validated this param — beat stale mutation flags
        // from match/get patterns (`lookup_borrowed` key used only in `map.get(key)`).
        if self.str_ref_optimizable_param(analyzed, param_name) {
            return false;
        }
        if matches!(ownership_hint, Some(OwnershipMode::MutBorrowed)) {
            return true;
        }
        if matches!(
            self.get_param_ownership(param_name, analyzed),
            Some(OwnershipMode::MutBorrowed)
        ) {
            return true;
        }
        if matches!(
            self.param_ownership_for_formal_demotion(param_name, analyzed),
            Some(OwnershipMode::Owned)
        ) {
            // Multiparam store forwards intentionally demote Owned formals to `&T`
            // and `.clone()` at owned callee sites (regression-047 `apply_patch_put`).
            if let Some(param) = analyzed
                .decl
                .parameters
                .iter()
                .find(|p| p.name == *param_name)
            {
                if self.param_should_emit_borrowed_delegation_formal(param, &analyzed.decl) {
                    return false;
                }
            }
            return true;
        }
        if self.param_stored_in_owned_payload(analyzed.decl.body.as_slice(), param_name) {
            return true;
        }
        // Returned formals must stay owned (`mut out: Vec<u8> → out` / P3.298).
        // Prior: `mutated && !returned` allowed demotion when BOTH were true.
        if analyzed.returned_parameters.contains(param_name) {
            if let Some(param) = analyzed
                .decl
                .parameters
                .iter()
                .find(|p| p.name == *param_name)
            {
                if self.associated_text_identity_return_may_borrow(&analyzed.decl, param, analyzed)
                {
                    return false;
                }
            }
            return true;
        }
        analyzed.mutated_parameters.contains(param_name)
    }
}
