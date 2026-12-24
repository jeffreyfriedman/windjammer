//! Unified call-site borrow lowering.
//!
//! Centralizes decisions about when to emit `&`, `&mut`, strip `&`, or strip `.clone()` at
//! method/function call sites based on effective parameter ownership and formal types.

use crate::analyzer::{FunctionSignature, OwnershipMode};
use crate::codegen::rust::call_signature_resolution::effective_param_ownership_for_arg;
use crate::codegen::rust::expression_utilities;
use crate::codegen::rust::rust_coercion_rules::Coercion;
use crate::codegen::rust::stdlib_method_traits;
use crate::codegen::rust::string_utilities;
use crate::codegen::rust::types;
use crate::parser::{Expression, Literal, Type};

/// Plain WJ `string` formals that emit owned `String` at call sites until codegen confirms `&str`.
pub(crate) use crate::ir::emission_contract::plain_string_formal_passes_owned_at_call_site;

/// Whether codegen recorded (or unambiguously converged) a shared-ref Rust formal for `param_idx`.
pub(crate) use crate::ir::emission_contract::callee_emits_shared_rust_ref_param;

fn type_is_vec_container(t: &Type) -> bool {
    crate::type_classification::type_is_vec_container(t)
}

pub(crate) fn expression_is_vec_macro_literal(expr: &Expression) -> bool {
    matches!(expr, Expression::MacroInvocation { name, .. } if name == "vec")
}

/// `vec![…]` macro or array literal producing an owned `Vec` at a call site.
pub(crate) fn expression_is_vec_literal_producer(expr: &Expression) -> bool {
    expression_is_vec_macro_literal(expr) || matches!(expr, Expression::Array { .. })
}

/// Zero-arg stdlib empty constructor (`Vec::new`, `HashMap::new`, `vec![]`, …).
///
/// Type-driven: zero-arg *associated* call (`Type::…()`) on a
/// [`is_stdlib_default_empty_type`] type. Method spelling is not consulted —
/// associated zero-arg formals on these types are empty factories (`new`/`default`).
pub(crate) fn expression_is_stdlib_empty_default_constructor(expr: &Expression) -> bool {
    if expression_is_vec_macro_literal(expr) {
        return true;
    }
    let Expression::Call {
        function,
        arguments,
        ..
    } = expr
    else {
        return false;
    };
    if !arguments.is_empty() {
        return false;
    }
    let type_name = match &**function {
        Expression::FieldAccess { object, .. } => match &**object {
            Expression::Identifier { name, .. } => Some(name.as_str()),
            _ => None,
        },
        Expression::Identifier { name, .. } => name.rsplit_once("::").map(|(ty, _)| ty),
        _ => None,
    };
    type_name.is_some_and(|ty| {
        crate::codegen::rust::stdlib_method_traits::is_stdlib_default_empty_type(ty)
    })
}

/// Back-compat alias — prefer [`expression_is_stdlib_empty_default_constructor`].
pub(crate) fn expression_is_vec_new_constructor(expr: &Expression) -> bool {
    expression_is_stdlib_empty_default_constructor(expr)
}

fn expression_is_owned_vec_at_call_site<'ast>(
    gen: &crate::codegen::rust::generator::CodeGenerator<'ast>,
    arg_expr: &Expression<'ast>,
) -> bool {
    if expression_is_vec_new_constructor(arg_expr) {
        return true;
    }
    if matches!(arg_expr, Expression::Array { .. }) {
        return true;
    }
    if gen
        .infer_expression_type(arg_expr)
        .is_some_and(|t| type_is_vec_container(&t))
    {
        return true;
    }
    let Expression::Identifier { name, .. } = arg_expr else {
        return false;
    };
    gen.local_var_types
        .get(name)
        .is_some_and(type_is_vec_container)
}

pub(crate) fn callee_arg_expects_shared_vec_ref(sig: &FunctionSignature, arg_index: usize) -> bool {
    let pidx = sig.arg_param_index(arg_index);
    // Owned emission wins over stale analyzer `Reference(Vec)` / Borrowed stubs.
    if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, pidx) {
        return false;
    }
    // Codegen-confirmed `&Vec<T>` beats stale bare `Vec<T>` in formal_param_types
    // (unused readonly params like `outs` vs used `deps` in the same signature).
    if callee_emits_shared_rust_ref_param(sig, pidx) {
        return true;
    }
    // Bare `Vec<T>` formals are owned — never auto-borrow at the call site.
    if sig
        .formal_param_type(pidx)
        .or_else(|| sig.param_types.get(pidx))
        .is_some_and(type_is_vec_container)
    {
        return false;
    }
    sig.param_types
        .get(pidx)
        .is_some_and(|t| matches!(t, Type::Reference(inner) if type_is_vec_container(inner)))
}

/// Borrow owned local `Vec` bindings when the converged callee formal is `&Vec<T>`.
pub(crate) fn maybe_borrow_owned_vec_local_for_ref_formal<'ast>(
    gen: &crate::codegen::rust::generator::CodeGenerator<'ast>,
    sig: &FunctionSignature,
    arg_index: usize,
    arg_expr: &Expression<'ast>,
    coerced: String,
    receiver_type: Option<&str>,
    method: Option<&str>,
    arg_count: Option<usize>,
) -> String {
    if coerced.starts_with('&') {
        return coerced;
    }
    // helper/callee temps (`encode_startup()`, `empty_bakeoff_run()`)
    // coerce to `&Vec<T>` / `&T` via Rust autoborrow — never prefix `&`.
    if matches!(
        arg_expr,
        Expression::Call { .. } | Expression::MethodCall { .. }
    ) {
        return coerced;
    }
    // AST/type-driven only — never string-prefix `Vec::new()` heuristics.
    if !expression_is_owned_vec_at_call_site(gen, arg_expr) {
        return coerced;
    }

    let count = arg_count.unwrap_or(arg_index + 1);
    if let (Some(rt), Some(method)) = (receiver_type, method) {
        let qualified = format!("{rt}::{method}");
        if let Some(resolved) = gen.resolve_method_function_signature(rt, method, count) {
            if let Some(refreshed) =
                gen.refresh_call_site_signature_for_arg(Some(resolved), &qualified, arg_index)
            {
                if callee_arg_expects_shared_vec_ref(&refreshed, arg_index) {
                    return format!("&{coerced}");
                }
            }
        }
        if let Some(global) = gen.get_signature_with_global(&qualified) {
            if callee_arg_expects_shared_vec_ref(global, arg_index) {
                return format!("&{coerced}");
            }
        }
    }

    if let Some(refreshed) =
        gen.refresh_call_site_signature_for_arg(Some(sig.clone()), sig.name.as_str(), arg_index)
    {
        if callee_arg_expects_shared_vec_ref(&refreshed, arg_index) {
            return format!("&{coerced}");
        }
    }

    if callee_arg_expects_shared_vec_ref(sig, arg_index) {
        return format!("&{coerced}");
    }

    if let Some(global) = gen.global_signature_registry.as_ref() {
        let lookup_keys: Vec<String> = match (receiver_type, method) {
            (Some(rt), Some(method)) => vec![format!("{rt}::{method}"), method.to_string()],
            _ => vec![sig.name.clone()],
        };
        for key in lookup_keys {
            if let Some(gs) = global
                .get_signature(&key)
                .or_else(|| global.lookup_method(&key))
            {
                if callee_arg_expects_shared_vec_ref(gs, arg_index) {
                    return format!("&{coerced}");
                }
            }
        }
    }

    coerced
}

/// Whether a user free-function call must not add `&` because callee formals emit owned
/// `String` (or registry refresh recorded owned contract) despite stale call-site borrow metadata.
pub(crate) fn skip_stale_borrow_on_owned_user_free_fn(
    registry: &crate::analyzer::SignatureRegistry,
    callee_name: &str,
    call_sig: &FunctionSignature,
    param_idx: usize,
    arg_index: usize,
) -> bool {
    skip_stale_borrow_on_owned_user_free_fn_with_global(
        registry,
        None,
        callee_name,
        call_sig,
        param_idx,
        arg_index,
        callee_name,
    )
}

/// Resolve a bare free-fn name against direct keys and `{module}::{name}` suffixes.
fn lookup_free_fn_signature<'a>(
    registry: &'a crate::analyzer::SignatureRegistry,
    callee_name: &str,
) -> Option<&'a FunctionSignature> {
    let simple = callee_name.rsplit("::").next().unwrap_or(callee_name);
    registry
        .get_signature(callee_name)
        .or_else(|| registry.get_signature(simple))
        .or_else(|| registry.find_unique_signature_ending_with(simple))
}

/// Same as [`skip_stale_borrow_on_owned_user_free_fn`] but also consults a converged
/// global registry so cross-module `&str` emission is not treated as a stale borrow.
pub(crate) fn skip_stale_borrow_on_owned_user_free_fn_with_global(
    registry: &crate::analyzer::SignatureRegistry,
    global: Option<&crate::analyzer::SignatureRegistry>,
    _callee_name: &str,
    call_sig: &FunctionSignature,
    param_idx: usize,
    arg_index: usize,
    registry_lookup_name: &str,
) -> bool {
    let check = |sig: &FunctionSignature, pidx: usize| -> bool {
        // Codegen confirmed shared-ref (`&str`) — never skip the borrow prefix.
        if callee_emits_shared_rust_ref_param(sig, pidx) {
            return false;
        }
        if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, pidx) {
            return true;
        }
        // Codegen recorded owned `String` emission — peel even when analyzer ownership
        // is still Borrowed (`build_html(name: String)`).
        if crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string(
            sig, pidx,
        ) && sig
            .emitted_rust_ref_params
            .as_ref()
            .and_then(|flags| flags.get(pidx))
            .copied()
            == Some(false)
        {
            return true;
        }
        // Analyzer Borrowed on plain WJ `string` is not enough to keep `&` — emission
        // contract decides (see `plain_string_formal_passes_owned_at_call_site`).
        plain_string_formal_passes_owned_at_call_site(sig, pidx)
    };
    // Any codegen-confirmed shared-ref formal must keep the borrow prefix.
    // Do not treat stale analyzer `param_types: Reference(str)` as emission truth —
    // that undoes plain WJ `string` / owned `String` contracts (P3.389 regression).
    let any_emits_shared_ref = |sig: &FunctionSignature| {
        let pidx = sig.arg_param_index(arg_index);
        callee_emits_shared_rust_ref_param(sig, pidx)
    };
    // Runtime-std homonym (`strings::join`) must not freeze `&` on a distinct
    // local user API (`join(string, string)` owned relative).
    if let Some(local) = lookup_free_fn_signature(registry, registry_lookup_name) {
        if crate::codegen::rust::signature_promotion::user_owned_slot_beats_stdlib_homonym(
            local, call_sig, arg_index,
        ) {
            return true;
        }
        if let Some(g) = global.and_then(|g| lookup_free_fn_signature(g, registry_lookup_name)) {
            if crate::codegen::rust::signature_promotion::user_owned_slot_beats_stdlib_homonym(
                local, g, arg_index,
            ) {
                return true;
            }
        }
    }
    if any_emits_shared_ref(call_sig)
        || global
            .and_then(|g| lookup_free_fn_signature(g, registry_lookup_name))
            .is_some_and(any_emits_shared_ref)
        || lookup_free_fn_signature(registry, registry_lookup_name)
            .is_some_and(any_emits_shared_ref)
    {
        return false;
    }
    // Path-dep imports (`use dep::fn` → `dep::fn` lookup): per-arg global metadata decides
    // auto-borrow vs owned move — never blanket-`&` all string args (wj-todo-cli validate).
    if registry_lookup_name.contains("::") {
        if let Some(global) = global {
            if let Some(rs) = global
                .get_signature(registry_lookup_name)
                .or_else(|| lookup_free_fn_signature(global, registry_lookup_name))
            {
                let pidx = rs.arg_param_index(arg_index);
                if any_emits_shared_ref(rs) {
                    return false;
                }
                return check(rs, pidx);
            }
        }
        return false;
    }
    if check(call_sig, param_idx) {
        return true;
    }
    // call_sig inconclusive (no emission flags): only then consult other registries for
    // owned-string skip. Never let a stale all-false local refresh override a Borrowed
    // call_sig when no registry confirmed shared-ref above.
    if call_sig.emitted_rust_ref_params.is_some() {
        return false;
    }
    lookup_free_fn_signature(registry, registry_lookup_name)
        .or_else(|| global.and_then(|g| lookup_free_fn_signature(g, registry_lookup_name)))
        .is_some_and(|rs| {
            let pidx = rs.arg_param_index(arg_index);
            check(rs, pidx)
        })
}

/// Lowering actions to apply to a generated argument expression string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CallSiteBorrowDecision {
    pub add_ref: bool,
    pub add_mut_ref: bool,
    pub strip_ref: bool,
    pub strip_clone: bool,
}

/// Effective ownership for call argument `arg_index`, honoring formal owned types.
pub fn effective_ownership_for_call_arg(
    sig: &FunctionSignature,
    arg_index: usize,
) -> OwnershipMode {
    effective_param_ownership_for_arg(sig, arg_index)
}

fn is_collection_key_arg(
    sig: &FunctionSignature,
    arg_index: usize,
    receiver_type: Option<&str>,
) -> bool {
    stdlib_method_traits::is_collection_key_lookup(sig, arg_index, receiver_type)
}

pub fn expression_supports_shared_borrow_at_call_site(
    arg_expr: &Expression,
    arg_str: &str,
) -> bool {
    if expression_is_vec_macro_literal(arg_expr) {
        return true;
    }
    if matches!(
        arg_expr,
        Expression::Identifier { .. } | Expression::FieldAccess { .. } | Expression::Index { .. }
    ) {
        return true;
    }
    // Constructor / factory rvalues (`QuestId::from_u32(n)`) and unary temps borrow to `&T`.
    if matches!(
        arg_expr,
        Expression::Call { .. } | Expression::MethodCall { .. } | Expression::Unary { .. }
    ) && !expression_is_copy_literal(arg_expr)
    {
        return true;
    }
    // String concat / format temps: AST may still be Binary while emit text is
    // `_tempN` or `format!(...)` — both produce owned String borrowable as `&str`.
    if arg_str.starts_with("_temp") && arg_str.chars().skip(5).all(|c| c.is_ascii_digit()) {
        return true;
    }
    if arg_str.contains("format!(") || matches!(arg_expr, Expression::Binary { .. }) {
        return true;
    }
    // Owned String producers (`i32.to_string()`, etc.) passed to `&str` formals.
    arg_str.ends_with(".to_string()") || arg_str.ends_with(".to_owned()")
}

pub fn expression_is_copy_literal(arg_expr: &Expression) -> bool {
    matches!(
        arg_expr,
        Expression::Literal {
            value: Literal::Int(_)
                | Literal::IntSuffixed(_, _)
                | Literal::Float(_)
                | Literal::Bool(_)
                // P3.402: `path.split('.')` — char is Copy and implements Pattern by value;
                // prefixing `&` yields `&char`, which is not a valid Pattern (E0277).
                | Literal::Char(_),
            ..
        }
    )
}

pub fn expression_is_string_literal(arg_expr: &Expression) -> bool {
    string_literal_of(arg_expr).is_some()
}

/// The text literal `arg_expr` is, directly or as `"lit".to_string()`.
pub fn string_literal_of<'e>(arg_expr: &'e Expression) -> Option<&'e Literal> {
    match arg_expr {
        Expression::Literal { value: lit @ Literal::String(_), .. } => Some(lit),
        Expression::MethodCall { method, object, .. } if crate::type_classification::is_language_level_owned_string_convert(method.as_str()) => match &**object {
            Expression::Literal { value: lit @ Literal::String(_), .. } => Some(lit),
            _ => None,
        },
        _ => None,
    }
}

/// User wrote `*binding` on a Copy pointee — strip spurious `.clone()` on the binding
/// (`*entity.clone()` → `*entity`) from owned-value-context auto-clone.
pub fn normalize_explicit_deref_copy_operand(arg_expr: &Expression, s: &str) -> String {
    match arg_expr {
        Expression::Unary {
            op: crate::parser::UnaryOp::Deref,
            operand,
            ..
        } => {
            if let Expression::Identifier { name, .. } = &**operand {
                if s.contains(&format!("{name}.clone()")) || s.contains(&format!("*{name}.clone()"))
                {
                    return format!("*{name}");
                }
            }
        }
        Expression::Identifier { name, .. } => {
            // Autoderef of `&i32` → `*r`; drop redundant width casts.
            let mut t = s.trim();
            if crate::ir::coercion::parens_wrap_whole(t) {
                t = t[1..t.len() - 1].trim();
            }
            if let Some(inner) = t.strip_prefix('*').map(str::trim) {
                for suffix in [" as i32", " as i64", " as u32", " as u64"] {
                    if let Some(base) = inner.strip_suffix(suffix) {
                        let base = base.trim().trim_matches(|c| c == '(' || c == ')');
                        if base == name {
                            return format!("*{name}");
                        }
                    }
                }
            }
        }
        _ => {}
    }
    s.to_string()
}

/// User wrote explicit `*expr` (or `(*expr).field`) — do not prefix `&` at the call site.
pub fn user_wrote_explicit_deref(arg_expr: &Expression) -> bool {
    match arg_expr {
        Expression::Unary {
            op: crate::parser::UnaryOp::Deref,
            ..
        } => true,
        Expression::FieldAccess { object, .. } => {
            matches!(
                &**object,
                Expression::Unary {
                    op: crate::parser::UnaryOp::Deref,
                    ..
                }
            ) || user_wrote_explicit_deref(object)
        }
        Expression::Binary { left, right, .. } => {
            user_wrote_explicit_deref(left) || user_wrote_explicit_deref(right)
        }
        Expression::Unary { operand, .. } => user_wrote_explicit_deref(operand),
        Expression::Cast { expr, .. } => user_wrote_explicit_deref(expr),
        _ => false,
    }
}

/// Identifier (or `&ident`) at the root of a call argument expression.
pub fn borrow_target_identifier_name(arg_expr: &Expression) -> Option<String> {
    match arg_expr {
        Expression::Identifier { name, .. } => Some(name.clone()),
        Expression::Unary {
            op: crate::parser::UnaryOp::Ref,
            operand,
            ..
        } => match &**operand {
            Expression::Identifier { name, .. } => Some(name.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Drop a user-written `&` when the binding already emits as a shared Rust reference.
pub fn strip_redundant_borrow_on_ref_binding(arg_expr: &Expression, arg_str: &mut String) {
    let Some(name) = borrow_target_identifier_name(arg_expr) else {
        return;
    };
    if arg_str.starts_with('&') && !arg_str.starts_with("&mut ") {
        let base = crate::codegen::rust::expression_utilities::borrow_base_expr(arg_str);
        if base == name.as_str() {
            *arg_str = name;
        }
    }
}

/// Strip a leading `&ident` only when the binding already lowers as a Rust shared ref
/// (`key: &str` → `map.get(key)`, never `map.get(&key)` / `&&str`).
pub fn strip_double_ref_on_shared_binding(
    arg_expr: &Expression,
    arg_str: &mut String,
    binding_already_shared_ref: bool,
) {
    if !binding_already_shared_ref {
        return;
    }
    strip_redundant_borrow_on_ref_binding(arg_expr, arg_str);
}

/// Bare formal at a user arg slot is a Copy pass-by-value scalar (`i64`, `bool`, …).
///
/// Uses AST `formal_param_types` when present; otherwise unwraps converged `Reference(T)`.
// P3.635 / stale `Borrowed` passthrough from inner `HashMap::get` must not
/// force `&label` at `get_label(label: i64)` call sites.
// P3.635 + P3.637 belt after terminal IR reconcile on method args.
pub(crate) fn reconcile_method_call_owned_copy_scalar_identifier_arg(
    gen: &crate::codegen::rust::CodeGenerator<'_>,
    coerced: &mut String,
    arg_expr: &Expression,
    contract_sig: &FunctionSignature,
    user_arg_index: usize,
    receiver_rt: Option<&str>,
) {
    let Expression::Identifier { name, .. } = arg_expr else {
        return;
    };
    let pidx = contract_sig.arg_param_index(user_arg_index);
    let callee_owned_copy_scalar =
        callee_user_arg_bare_formal_is_copy_pass_by_value(contract_sig, user_arg_index);
    let callee_shared = !callee_owned_copy_scalar
        && (crate::ir::emission_contract::callee_emits_shared_rust_ref_param(contract_sig, pidx)
            || crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(contract_sig, pidx)
            || contract_sig
                .formal_param_type(pidx)
                .or_else(|| contract_sig.param_types.get(pidx))
                .is_some_and(string_utilities::param_is_rust_str_ref));
    if callee_shared
        && !gen.binding_is_copy_pass_by_value_scalar(name)
        && !gen.local_should_move_into_owned_text_formal(name, contract_sig, user_arg_index)
    {
        let base = expression_utilities::borrow_base_expr(coerced)
            .trim_end_matches(".clone()")
            .trim()
            .to_string();
        if !base.starts_with('&') {
            *coerced = format!("&{base}");
        } else {
            *coerced = base;
        }
        // never leave `&*ident` for text into `&str` — bare/`&ident` coerces.
        if coerced.starts_with("&*") {
            let rest = coerced["&*".len()..].trim();
            if rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                *coerced = rest.to_string();
            }
        }
    }
    if gen.local_should_move_into_owned_text_formal(name, contract_sig, user_arg_index)
        && coerced.starts_with('&')
        && !coerced.starts_with("&mut ")
    {
        *coerced = expression_utilities::borrow_base_expr(coerced).to_string();
    }
    let is_ck = gen.is_collection_key_lookup_at_site(contract_sig, user_arg_index, receiver_rt);
    if callee_owned_copy_scalar
        && !is_ck
        && coerced.starts_with('&')
        && !coerced.starts_with("&mut ")
    {
        let base = expression_utilities::borrow_base_expr(coerced);
        if base == name.as_str() {
            *coerced = name.clone();
        }
    }
}

pub(crate) fn callee_user_arg_bare_formal_is_copy_pass_by_value(
    sig: &FunctionSignature,
    user_arg_index: usize,
) -> bool {
    let pidx = sig.arg_param_index(user_arg_index);
    // A formal the declaration spells `&T` (`Vec::contains(&self, x: &T)`) takes a borrow even when `T` is
    // Copy; only the body-converged `param_types` wrap (no declared formals) is peeled below.
    if !sig.formal_param_types.is_empty()
        && matches!(sig.formal_param_types.get(pidx), Some(Type::Reference(_) | Type::MutableReference(_)))
    {
        return false;
    }
    let bare = if let Some(t) = sig.formal_param_type(pidx) {
        match t {
            Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
            other => other,
        }
    } else if let Some(t) = sig.param_types.get(pidx) {
        match t {
            Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
            other => other,
        }
    } else {
        return false;
    };
    crate::type_classification::is_copy_pass_by_value_formal(bare)
}

/// `param_types` encodes body-converged shared borrow (`Reference(T)` + Borrowed) for a
/// non-Copy aggregate — trust the registry wrap even without `emitted_rust_ref_params`.
fn registry_param_types_indicate_shared_borrow(
    sig: &FunctionSignature,
    param_idx: usize,
    param_ty: &Type,
) -> bool {
    let Type::Reference(inner) = param_ty else {
        return false;
    };
    if sig
        .emitted_rust_ref_params
        .as_ref()
        .and_then(|flags| flags.get(param_idx))
        .copied()
        == Some(false)
    {
        return false;
    }
    // Plain WJ `string` formals need `emitted_rust_ref_params` — stale `Reference(str)`
    // alone must not claim shared-ref emission (circular-dep / multipass).
    if crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string(
        sig, param_idx,
    ) {
        return false;
    }
    if !matches!(
        sig.param_ownership.get(param_idx),
        Some(OwnershipMode::Borrowed | OwnershipMode::MutBorrowed)
    ) {
        return false;
    }
    let bare = inner.as_ref();
    let is_copy_aggregate = (crate::codegen::rust::type_analysis::is_copy_type(bare)
        || matches!(
            bare,
            Type::Custom(name) if crate::type_classification::is_known_copy_aggregate(name)
        ))
        && !crate::type_classification::is_copy_pass_by_value_formal(bare);
    !is_copy_aggregate
}

/// Bare formal type is a Copy aggregate that emits by value (not `&T`).
///
/// Used to detect stale `Reference(Lsn)`-style metadata that must not force
/// call-site `&` when the Rust formal is owned Copy (regression-060).
pub fn bare_type_is_copy_aggregate_owned_formal(
    bare: &Type,
    is_type_copy: impl FnOnce(&Type) -> bool,
) -> bool {
    (is_type_copy(bare)
        || matches!(
            bare,
            Type::Custom(name) if crate::type_classification::is_known_copy_aggregate(name)
        ))
        && !crate::type_classification::is_copy_pass_by_value_formal(bare)
}

/// Signature formal slot is a Copy-aggregate owned contract (stale `&T` metadata ignored
/// unless codegen recorded shared-ref emission).
pub fn sig_formal_is_copy_aggregate_owned(
    sig: &FunctionSignature,
    param_idx: usize,
    is_type_copy: impl FnOnce(&Type) -> bool,
) -> bool {
    sig.formal_param_type(param_idx).is_some_and(|t| {
        let bare = match t {
            Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
            other => other,
        };
        bare_type_is_copy_aggregate_owned_formal(bare, is_type_copy)
            && !callee_emits_shared_rust_ref_param(sig, param_idx)
    })
}

/// Final pass: map/set lookup keys need `&K` at the Rust call site.
pub fn finalize_collection_key_call_site_arg(
    sig: Option<&FunctionSignature>,
    arg_index: usize,
    arg_expr: &Expression,
    arg_str: &mut String,
    arg_already_rust_ref: bool,
    receiver_type: Option<&str>,
    arg_binding_already_shared_ref: bool,
) {
    let Some(sig) = sig else {
        return;
    };
    let strip_leading_shared_ref = |s: &mut String| {
        if s.starts_with("&mut ") {
            return;
        }
        if let Some(rest) = s.strip_prefix('&') {
            *s = rest.to_string();
        }
    };
    let key_formal_is_copy = {
        let param_idx = sig.arg_param_index(arg_index);
        sig.param_types
            .get(param_idx)
            .or_else(|| sig.formal_param_type(param_idx))
            .is_some_and(|t| {
                let bare = match t {
                    Type::Reference(inner) | Type::MutableReference(inner) => inner.as_ref(),
                    other => other,
                };
                crate::codegen::rust::type_analysis_pure::is_copy_type(bare)
                    || matches!(
                        bare,
                        Type::Custom(n)
                            if matches!(
                                n.as_str(),
                                "usize" | "isize" | "u8" | "u16" | "u32" | "u64" | "i8" | "i16"
                                    | "i32" | "i64" | "bool" | "char" | "f32" | "f64"
                            )
                    )
            })
    };
    // Explicit `*x` / `(*x).field` already yields a Copy value — Rust auto-borrows for
    // `&T` formals. Re-prefixing `&` produces `&*x` / `&(x).field` (auto_ref_deref_copy).
    // Same for Copy field access when the Deref was lowered away (`(entity_ref).id`).
    if user_wrote_explicit_deref(arg_expr)
        || (key_formal_is_copy && matches!(arg_expr, Expression::FieldAccess { .. }))
    {
        strip_leading_shared_ref(arg_str);
        return;
    }
    let is_ck = is_collection_key_arg(sig, arg_index, receiver_type);
    if arg_binding_already_shared_ref || arg_already_rust_ref {
        // Already `&str` / `&T` — HashMap::get wants `&Q`. Never `.clone()` into the key.
        expression_utilities::strip_trailing_clone(arg_str);
        // P3.658: emit-truth shared refs (`key: &str`) must not become `get(&key)`.
        if arg_already_rust_ref {
            if arg_str.starts_with('&') && !arg_str.starts_with("&mut ") {
                if let Some(rest) = arg_str.strip_prefix('&') {
                    *arg_str = rest.to_string();
                }
            }
            return;
        }
        // P3.635 / owned Copy formals (`label: i64`) may still sit in
        // `inferred_borrowed_params` from stale map-key body inference — emit explicit
        // `&label` for collection-key callees (tip truth + product grep gates).
        // Only when the binding is *not* an emitted Rust shared ref (demoted `&str`).
        if is_ck
            && !arg_str.starts_with('&')
            && key_formal_is_copy
            && matches!(arg_expr, Expression::Identifier { .. })
        {
            expression_utilities::apply_shared_borrow_prefix(arg_str);
        }
        return;
    }
    if is_collection_key_arg(sig, arg_index, receiver_type)
        && arg_str.ends_with(".clone()")
        && matches!(arg_expr, Expression::Identifier { .. })
    {
        expression_utilities::strip_trailing_clone(arg_str);
    }
    if !is_ck || arg_str.starts_with('&') {
        return;
    }
    if arg_str.ends_with(".to_string()")
        && matches!(
            arg_expr,
            Expression::Identifier { .. } | Expression::FieldAccess { .. }
        )
    {
        *arg_str = arg_str.trim_end_matches(".to_string()").to_string();
    }
    if expression_is_string_literal(arg_expr) || expression_is_copy_literal(arg_expr) {
        // Match arms that bind `HashMap<string, _>` may blanket-own every string
        // literal (`.to_string()`). Collection key lookups still want `&str`.
        if expression_is_string_literal(arg_expr) {
            crate::codegen::rust::string_utilities::normalize_owned_string_producer_for_str_ref_param(
                arg_expr, arg_str,
            );
        }
        return;
    }
    if let Expression::Cast { type_, .. } = arg_expr {
        if crate::codegen::rust::type_analysis_pure::is_copy_type(type_) {
            return;
        }
        *arg_str = format!("&({arg_str})");
        return;
    }
    if arg_already_rust_ref {
        return;
    }
    // Composite keys `(x, y)` / struct literals: Rust needs `&(...)` not `.clone()`.
    if arg_str.ends_with(".clone()")
        && matches!(
            arg_expr,
            Expression::Identifier { .. }
                | Expression::Tuple { .. }
                | Expression::StructLiteral { .. }
        )
    {
        if let Some(stripped) = arg_str.strip_suffix(".clone()") {
            *arg_str = stripped.to_string();
        }
    }
    if matches!(
        arg_expr,
        Expression::Tuple { .. } | Expression::StructLiteral { .. }
    ) && !arg_str.starts_with('&')
    {
        *arg_str = format!("&({arg_str})");
        return;
    }
    crate::codegen::rust::expression_utilities::apply_shared_borrow_prefix(arg_str);
}

/// Apply [`CallSiteBorrowDecision`] to generated argument Rust source.
pub fn apply_call_site_borrow(decision: &CallSiteBorrowDecision, arg_str: &mut String) {
    if decision.strip_ref {
        if arg_str.starts_with("&mut ") {
            *arg_str = arg_str["&mut ".len()..].to_string();
        } else if arg_str.starts_with('&') {
            *arg_str = arg_str[1..].to_string();
        }
    }

    if decision.strip_clone {
        expression_utilities::strip_trailing_clone(arg_str);
    }

    if decision.add_mut_ref
        && !arg_str.starts_with("&mut ") {
            Coercion::BorrowMut.apply(arg_str);
        }

    if decision.add_ref && !arg_str.starts_with('&') {
        crate::codegen::rust::expression_utilities::apply_shared_borrow_prefix(arg_str);
    }
}

pub(crate) fn callee_formal_is_owned_vec_container(sig: &FunctionSignature, pidx: usize) -> bool {
    // P3.390: shared-ref emission beats bare WJ `Vec` AST.
    if callee_emits_shared_rust_ref_param(sig, pidx)
        || sig
            .emitted_rust_ref_params
            .as_ref()
            .and_then(|flags| flags.get(pidx))
            .copied()
            == Some(true)
    {
        return false;
    }
    if crate::codegen::rust::signature_promotion::bare_formal_is_vec_or_map(sig, pidx) {
        return true;
    }
    sig.formal_param_type(pidx)
        .or_else(|| sig.param_types.get(pidx))
        .is_some_and(|t| {
            !matches!(t, Type::Reference(_) | Type::MutableReference(_)) && type_is_vec_container(t)
        })
}

// P3.353 balance: explicit `argv.clone()` into owned `Vec` callees is a move when
/// the caller param is not reused; sequential multi-call reuse keeps `.clone()`.
/// A move needs an owned value: a parameter emitted as `&Vec` (ownership inference
/// borrowed it) keeps its `.clone()`, which is the conversion to the owned formal.
pub(crate) fn reconcile_explicit_user_clone_into_owned_vec_formal<'ast>(
    gen: &crate::codegen::rust::generator::CodeGenerator<'ast>,
    arg_expr: &Expression<'ast>,
    coerced: String,
    sig: &FunctionSignature,
    arg_index: usize,
) -> String {
    if !crate::codegen::rust::expression_helpers::is_explicit_user_clone_call(arg_expr) {
        return coerced;
    }
    let Some(name) =
        crate::codegen::rust::expression_helpers::explicit_user_clone_binding_name(arg_expr)
    else {
        return coerced;
    };
    let pidx = sig.arg_param_index(arg_index);
    if !callee_formal_is_owned_vec_container(sig, pidx) {
        return coerced;
    }
    if !gen
        .current_function_params
        .iter()
        .any(|p| p.name == name && type_is_vec_container(&p.type_))
    {
        return coerced;
    }
    if !gen.binding_emits_owned_value(name) {
        return coerced;
    }
    let preserve_clone = gen.caller_param_has_later_owned_formal_pass(name)
        || gen.local_binding_reused_after_current_statement(name)
        || gen.auto_clone_analysis.as_ref().is_some_and(|a| {
            a.needs_clone(name, gen.current_statement_idx).is_some() || a.needs_clone_anywhere(name)
        });
    if preserve_clone {
        return coerced;
    }
    name.to_string()
}

/// Reused owned `Vec` binding into an owned `Vec` formal — `.clone()`, never `&binding`.
pub(crate) fn clone_reused_binding_for_owned_vec_formal<'ast>(
    gen: &crate::codegen::rust::generator::CodeGenerator<'ast>,
    sig: &FunctionSignature,
    arg_index: usize,
    arg_expr: &Expression<'ast>,
    coerced: &str,
    callee_name: Option<&str>,
) -> Option<String> {
    let Expression::Identifier { name, .. } = arg_expr else {
        return None;
    };
    let pidx = sig.arg_param_index(arg_index);
    // P3.390: demoted `&Vec` must not receive `.clone()` (owned Vec → E0308).
    if callee_emits_shared_rust_ref_param(sig, pidx)
        || sig
            .emitted_rust_ref_params
            .as_ref()
            .and_then(|flags| flags.get(pidx))
            .copied()
            == Some(true)
        || gen.emitted_rust_ref_formals.contains(name)
        || gen.caller_formal_emitted_shared_ref(name)
    {
        return None;
    }
    let caller_vec = gen
        .current_function_params
        .iter()
        .any(|p| p.name == *name && type_is_vec_container(&p.type_));
    let owned_vec_slot = callee_formal_is_owned_vec_container(sig, pidx)
        || (caller_vec
            && callee_name.is_some_and(|c| {
                gen.callee_arg_emits_owned_contract(c, arg_index)
                    || gen.ir_callee_arg_emits_owned_contract(
                        &gen.signature_registry,
                        c,
                        arg_index,
                        None,
                        Some(sig),
                    )
            }));
    if !owned_vec_slot {
        return None;
    }
    let reused = gen.local_binding_reused_after_current_statement(name)
        || gen
            .auto_clone_analysis
            .as_ref()
            .is_some_and(|a| a.needs_clone(name, gen.current_statement_idx).is_some());
    if !reused {
        return None;
    }
    let base = crate::codegen::rust::expression_utilities::borrow_base_expr(coerced)
        .trim_end_matches(".clone()");
    Some(gen.append_clone_for_owned_non_copy_binding(name, base))
}

/// How to pass a hoisted `format!` / write!-block temp at a call site.
///
/// Signature-driven: shared-ref formals get `&_tempN`; owned string formals get `_tempN`.
/// Used by both free-function and method format-temp hoisting (DRY).
pub(crate) fn format_temp_arg_pass_expr(
    sig: Option<&FunctionSignature>,
    arg_index: usize,
    temp_name: &str,
    had_borrow_prefix: bool,
) -> String {
    if had_borrow_prefix {
        // Premature `&format!(...)` before hoist (Borrowed ownership / discard-only).
        // Only keep `&_temp` when codegen *explicitly* recorded a shared-ref formal.
        // Heuristic `callee_emits_shared_rust_ref_param` is too aggressive for trait-impl
        // discard that still emits `tenant_id: String` (P3.308).
        if let Some(sig) = sig {
            let param_idx = sig.arg_param_index(arg_index);
            if sig
                .emitted_rust_ref_params
                .as_ref()
                .and_then(|flags| flags.get(param_idx))
                .copied()
                == Some(true)
            {
                return format!("&{temp_name}");
            }
        }
        return temp_name.to_string();
    }
    let Some(sig) = sig else {
        return temp_name.to_string();
    };
    let param_idx = sig.arg_param_index(arg_index);
    if crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(sig, param_idx) {
        return temp_name.to_string();
    }
    if callee_emits_shared_rust_ref_param(sig, param_idx) {
        return format!("&{temp_name}");
    }
    // Bare WJ `string` without shared-ref emission → owned temp (P3.308).
    if crate::codegen::rust::call_signature_resolution::formal_is_plain_windjammer_string(
        sig, param_idx,
    ) {
        return temp_name.to_string();
    }
    if sig
        .param_type_for_arg(arg_index)
        .is_some_and(string_utilities::param_is_rust_str_ref)
    {
        return format!("&{temp_name}");
    }
    let wants_owned_string = matches!(
        effective_param_ownership_for_arg(sig, arg_index),
        OwnershipMode::Owned
    ) && sig.formal_param_type(param_idx).is_some_and(|t| {
        !matches!(t, Type::Reference(_) | Type::MutableReference(_))
            && types::is_windjammer_text_type(t)
    });
    if wants_owned_string {
        return temp_name.to_string();
    }
    // Plain WJ text formal with Borrowed ownership → shared ref at call site.
    if matches!(
        effective_param_ownership_for_arg(sig, arg_index),
        OwnershipMode::Borrowed
    ) && sig
        .formal_param_type(param_idx)
        .is_some_and(types::is_windjammer_text_type)
    {
        return format!("&{temp_name}");
    }
    // Converged plain text formal without owned emission → prefer borrow (readonly demotion).
    if sig.formal_param_type(param_idx).is_some_and(|t| {
        types::is_windjammer_text_type(t)
            && !matches!(t, Type::Reference(_) | Type::MutableReference(_))
    }) && !plain_string_formal_passes_owned_at_call_site(sig, param_idx)
    {
        return format!("&{temp_name}");
    }
    temp_name.to_string()
}

impl<'ast> crate::codegen::rust::generator::CodeGenerator<'ast> {
    /// Whether the formal at `arg_index` of the call-site signature wants `&arg` or an owned argument.
    pub(crate) fn call_site_slot_wants_ref_and_owned_for(
        &self,
        sig: &crate::analyzer::FunctionSignature,
        arg_index: usize,
        callee_name: &str,
    ) -> (bool, bool) {
        let slot_sig = self.refreshed_call_site_sig_for_arg(
            &self.signature_registry,
            callee_name,
            arg_index,
            sig,
        );
        let pidx = slot_sig.arg_param_index(arg_index);
        if crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
            &self.signature_registry,
            callee_name,
            Some(&slot_sig),
            arg_index,
        ) {
            return (true, false);
        }
        let wants_owned =
            crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(&slot_sig, pidx)
                || crate::codegen::rust::call_site_borrow::sig_formal_is_copy_aggregate_owned(
                    &slot_sig,
                    pidx,
                    |t| self.is_type_copy(t),
                );
        let wants_ref = !wants_owned
            && crate::ir::signature_bridge::call_site_needs_shared_ref_at_emit(&slot_sig, pidx);
        (wants_ref, wants_owned)
    }
}

impl<'ast> crate::codegen::rust::generator::CodeGenerator<'ast> {
    /// Whether the Rust value of `operand` is already a reference, by its type: a string literal or a text slice is
    /// `&str`, a binding or call typed `&T` is a reference; a number, `bool`, `char`, tuple or arithmetic is a value.
    /// A written `&` on a reference operand is redundant at a `key: &K` formal (`m.get(&"b")` on a `String`-keyed
    /// map passes `"b"`); on a value it is the borrow the formal needs (`m.get(&0)`).
    pub(in crate::codegen::rust) fn operand_rust_type_is_reference(&self, operand: &Expression<'ast>) -> bool {
        matches!(operand, Expression::Literal { value: crate::parser::Literal::String(_), .. })
            || self.expression_is_static_str_value(operand)
            || self.is_text_slice_expr(operand)
            || self.infer_expression_type(operand).is_some_and(|t| matches!(t, Type::Reference(_) | Type::MutableReference(_)))
    }
}

/// Rewrites each `param.clone()` in `cond` to `&param`, except the one wrapped by `string_to_ffi(..)` (an owned FfiString conversion).
pub(crate) fn borrow_stale_param_clones(cond: &str, param: &str) -> String {
    let clone_guard = format!("{param}.clone()");
    let ffi_wrapped = format!("string_to_ffi({clone_guard})");
    let ffi_marker = "\u{1}FFI_WRAPPED_CLONE\u{1}";
    cond.replace(&ffi_wrapped, ffi_marker)
        .replace(&clone_guard, &format!("&{param}"))
        .replace(ffi_marker, &ffi_wrapped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyzer::OwnershipMode;
    use crate::parser::Type;

    fn sig_with_formal(
        name: &str,
        param_types: Vec<Type>,
        formal_param_types: Vec<Type>,
        ownership: Vec<OwnershipMode>,
        has_self: bool,
    ) -> FunctionSignature {
        FunctionSignature {
            name: name.into(),
            param_types,
            formal_param_types,
            param_ownership: ownership,
            return_type: None,
            return_ownership: OwnershipMode::Owned,
            has_self_receiver: has_self,
            is_extern: false,
            emitted_rust_ref_params: None,
            string_ref_string_formal_params: None,
            field_extract_params: None,
            forwarding_borrow_params: None,
        }
    }

    #[test]
    fn registry_str_ref_param_emits_shared_borrow() {
        let mut sig = sig_with_formal(
            "TextBuffer::append_slice",
            vec![
                Type::Custom("TextBuffer".into()),
                Type::Reference(Box::new(Type::Custom("str".into()))),
            ],
            vec![Type::Custom("TextBuffer".into()), Type::String],
            vec![OwnershipMode::MutBorrowed, OwnershipMode::Borrowed],
            true,
        );
        sig.emitted_rust_ref_params = Some(vec![false, true]);
        let pidx = sig.arg_param_index(0);
        assert!(
            callee_emits_shared_rust_ref_param(&sig, pidx),
            "emitted_rust_ref_params + Reference(str) must emit shared borrow at call sites"
        );
    }

    #[test]
    fn borrowed_string_formal_without_codegen_confirmation_passes_owned() {
        let sig = sig_with_formal(
            "accept_label",
            vec![Type::Reference(Box::new(Type::Custom("str".into())))],
            vec![Type::String],
            vec![OwnershipMode::Borrowed],
            false,
        );
        assert!(
            !callee_emits_shared_rust_ref_param(&sig, 0),
            "stale borrow metadata alone must not force shared ref"
        );
        assert!(plain_string_formal_passes_owned_at_call_site(&sig, 0));
    }

    #[test]
    fn analyzer_bar_signature_plain_string_owned() {
        use crate::analyzer::Analyzer;
        use crate::lexer::Lexer;
        use crate::parser::Parser;

        let source = r#"
fn foo(x: string) -> bool {
    if x == "stop" { true } else { bar(x) }
}
fn bar(y: string) -> bool {
    if y == "stop" { false } else { foo(y) }
}
"#;
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize_with_locations();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().expect("parse");
        let mut analyzer = Analyzer::new();
        let (_, registry, _) = analyzer.analyze_program(&program).expect("analyze");
        let bar = registry.get_signature("bar").expect("bar");
        assert!(
            plain_string_formal_passes_owned_at_call_site(bar, 0),
            "formal={:?} param_types={:?}",
            bar.formal_param_types,
            bar.param_types
        );
    }

    #[test]
    fn apply_strip_clone_then_borrow() {
        let mut arg = "value.clone()".to_string();
        let decision = CallSiteBorrowDecision {
            add_ref: true,
            strip_clone: true,
            ..Default::default()
        };
        apply_call_site_borrow(&decision, &mut arg);
        assert_eq!(arg, "&value");
    }
}
