//! Lint-clean idiom lowering at method-call sites: iterator adapters called on collections (`.iter()`),
//! `Option<&T>.unwrap_or(default)`, `cmp(&x)` borrows and `usize` slice bounds.
//!
//! W0002 asks users to drop `.iter()`, so `v.map(f)` must compile. Rust only has
//! adapters on iterators, so we insert `.iter()` (borrowing, element type unchanged)
//! when the receiver's static type is a collection. Pure and type-driven.

use crate::codegen::rust::CodeGenerator;
use crate::parser::{Expression, Type};

use crate::analyzer::stdlib_method_traits::ITERATOR_ONLY_ADAPTERS as ITERATOR_ONLY;

/// The value type behind one reference (`&Option<T>` is read as `Option<T>`).
/// A signed default of an `Option<usize>` index: see `signed_index_default`.
pub(in crate::codegen::rust) struct SignedIndexDefault<'ast> {
    pub lazy: bool,
    pub default: &'ast Expression<'ast>,
    pub neg_literal: Option<i64>,
    pub is_i64: bool,
}

fn peel_ref(ty: &Type) -> &Type {
    match ty {
        Type::Reference(t) | Type::MutableReference(t) => t,
        other => other,
    }
}

/// Collections whose `.iter()` yields the adapters' input.
fn is_collection(ty: &Type) -> bool {
    match ty {
        Type::Vec(_) | Type::Array(..) => true,
        Type::Reference(t) | Type::MutableReference(t) => is_collection(t),
        Type::Parameterized(n, _) => matches!(
            n.as_str(),
            "Vec" | "VecDeque" | "HashSet" | "BTreeSet" | "HashMap" | "BTreeMap" | "BinaryHeap"
        ),
        _ => false,
    }
}

/// Whether `recv.method(..)` needs `.iter()` inserted after `recv`.
pub(super) fn needs_iter_prefix(recv_ty: Option<&Type>, method: &str, recv_text: &str) -> bool {
    needs_iter_prefix_for(recv_ty, method, recv_text, false)
}

/// `recv_is_adapter_call`: the receiver is itself an iterator-adapter call (`xs.filter(..)`), whose
/// result is an iterator even if the type inferer reports the collection type.
pub(super) fn needs_iter_prefix_for(
    recv_ty: Option<&Type>,
    method: &str,
    recv_text: &str,
    recv_is_adapter_call: bool,
) -> bool {
    if recv_is_adapter_call {
        return false;
    }
    if !ITERATOR_ONLY.contains(&method) {
        return false;
    }
    // `count`/`last`/`rev`... on an already-lowered iterator chain stay untouched.
    let already = recv_text.ends_with(".iter()")
        || recv_text.ends_with(".iter_mut()")
        || recv_text.ends_with(".into_iter()");
    !already && recv_ty.is_some_and(is_collection)
}

/// Drop a defaulted `_i32`/`_i64` suffix from a bare integer literal (slice bounds are `usize`).
pub(super) fn usize_bound(b: &str) -> String {
    for suffix in ["_i32", "_i64"] {
        if let Some(d) = b.strip_suffix(suffix) {
            if !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()) {
                return d.to_string();
            }
        }
    }
    b.to_string()
}

impl<'ast> CodeGenerator<'ast> {
    /// `w.clone()` where `w` is declared a reference to text (`&str` from `split`/`lines`/`chars`, a `&str` formal):
    /// `Clone` on a `&str` keeps the `&str`, but Windjammer `string.clone()` is an owned string, so it lowers to
    /// `.to_string()`. Decided by the receiver's declared type.
    pub(in crate::codegen::rust) fn clone_of_borrowed_text(&self, object: &Expression<'ast>) -> bool {
        matches!(self.infer_expression_type(object), Some(Type::Reference(inner)) if crate::codegen::rust::types::is_windjammer_text_type(&inner))
    }

    /// `x.clone()` where `x` is a `&str` formal the emitted signature takes by reference, or any receiver declared as a
    /// reference to text: the owned string, `.to_string()`. `None` otherwise.
    pub(in crate::codegen::rust) fn clone_of_text_ref_as_owned(&self, object: &Expression<'ast>, obj_str: &str) -> Option<String> {
        let emitted_str_ref = matches!(object, Expression::Identifier { name, .. }
            if self.emitted_rust_ref_formals.contains(name)
                && self.current_function_params.iter().any(|p| p.name == *name && crate::codegen::rust::types::is_windjammer_text_type(&p.type_)));
        (emitted_str_ref || self.clone_of_borrowed_text(object)).then(|| format!("{}.to_string()", obj_str.trim_end_matches(".clone()")))
    }

    /// An explicit `w.clone()` argument whose receiver is borrowed text (or an auto-cloned borrowed-text binding): the
    /// `.clone()` would keep the `&str`, so the argument is the owned string (`.to_string()`).
    pub(in crate::codegen::rust) fn own_clone_of_borrowed_text_arg(&self, arg_expr: &Expression<'ast>, coerced: String) -> String {
        match arg_expr {
            Expression::MethodCall { object, .. }
                if crate::codegen::rust::expression_helpers::is_explicit_user_clone_call(arg_expr)
                    && self.clone_of_borrowed_text(object) =>
            {
                match coerced.strip_suffix(".clone()") {
                    Some(base) => format!("{base}.to_string()"),
                    None => coerced,
                }
            }
            // The compiler's own auto-clone of a borrowed-text binding (no user `.clone()`): the same `&str` trap,
            // decided by the binding's declared/inferred type.
            Expression::Identifier { .. } if self.clone_of_borrowed_text(arg_expr) => match coerced.strip_suffix(".clone()") {
                Some(base) => format!("{base}.to_string()"),
                None => coerced,
            },
            _ => coerced,
        }
    }

    /// Does the receiver's (user) type define `method`? Then the call is not the stdlib one of that name.
    pub(in crate::codegen::rust) fn receiver_defines_method(&self, receiver_type: Option<&str>, method: &str) -> bool {
        receiver_type.is_some_and(|rt| self.method_exists_on_type_name(rt, method))
    }

    /// W0003-clean `v.map(f)`: insert `.iter()` when an iterator adapter is called on a collection-typed receiver.
    /// Method-call receivers (`m.keys()`, `s.split(..)`, `xs.filter(..)`) are already iterators or views whose
    /// inferred type is unreliable; only `clone`/`to_vec`/`collect` yield owned collections.
    pub(super) fn prefix_iter_for_collection_adapter(
        &self,
        object: &Expression<'ast>,
        method: &str,
        recv_ty: Option<&Type>,
        obj_str: &mut String,
    ) {
        let recv_is_adapter_call = matches!(
            object,
            Expression::MethodCall { method: m, .. } if !matches!(m.as_str(), "clone" | "to_vec" | "collect")
        );
        if needs_iter_prefix_for(recv_ty, method, obj_str, recv_is_adapter_call) {
            obj_str.push_str(".iter()");
        }
    }

    /// The one ownership decision for a payload default, read by `x.unwrap_or(d)` and by `x ?? d` alike: the
    /// default is an owned payload, so the receiver must give an owned payload too. When the receiver may not be
    /// moved, its value is read instead (a Copy option is copied, any other cloned; never `.as_ref()`, which makes
    /// the result a reference: rustc E0308 against the owned default, E0507 on a move). The receiver may not be
    /// moved when it is
    /// - a field whose root is behind a reference (a borrowed parameter, a borrowed loop or match binding),
    /// - a field of an owned binding that is read again after this statement (liveness), or
    /// - a binding the function emits as a reference (`&Option<T>`, declared or inferred).
    ///   An owned binding that is not read again is moved as is. Returns whether the receiver was rewritten.
    fn read_payload_default_receiver_by_value(&self, object: &Expression<'ast>, recv_ty: Option<&Type>, obj_str: &mut String) -> bool {
        let Some(owned @ (Type::Option(payload) | Type::Result(payload, _))) = recv_ty.map(peel_ref) else { return false };
        if matches!(payload.as_ref(), Type::Reference(_) | Type::MutableReference(_)) {
            return false;
        }
        let behind_reference = match object {
            Expression::FieldAccess { .. } => {
                self.field_access_root_is_behind_reference(object) || self.field_root_read_again(object)
            }
            Expression::Identifier { name, .. } => {
                matches!(recv_ty, Some(Type::Reference(_) | Type::MutableReference(_))) || self.binding_is_known_borrow(name)
            }
            _ => false,
        };
        if !behind_reference {
            return false;
        }
        let base = obj_str.strip_suffix(".as_ref()").unwrap_or(obj_str.as_str()).to_string();
        *obj_str = if self.is_type_copy(owned) || base.ends_with(".clone()") { base } else { format!("{base}.clone()") };
        true
    }

    /// Does the std declaration make `recv.method(d)` the payload default of an `Option<T>`/`Result<T, E>`: one parameter and a
    /// result of the payload type `T`? `lazy` asks for a default given as a function returning `T` (`unwrap_or_else`), otherwise
    /// the default is a `T` itself (`unwrap_or`). Decided by the declared signature, never by the method's name.
    fn declares_payload_default(&self, recv: Option<&Type>, method: &str, lazy: bool) -> bool {
        let Some(recv @ (Type::Option(payload) | Type::Result(payload, _))) = recv else { return false };
        let Some(sig) = self.core_surface().method_signature(recv, method, &[]) else { return false };
        let [param] = sig.params.as_slice() else { return false };
        let payload = payload.as_ref();
        // An unfixed payload (`Type::Infer`) comes back from the surface as the declaration's generic.
        let is_payload = |t: &Type| t == payload || (matches!(payload, Type::Infer) && matches!(t, Type::Generic(_)));
        sig.ret.as_ref().is_some_and(is_payload)
            && if lazy {
                matches!(param, Type::FunctionPointer { return_type: Some(r), .. } if is_payload(r))
            } else {
                is_payload(param)
            }
    }

    /// The one decision behind `idx.unwrap_or(d)` / `idx ?? d` on an `Option<usize>` (`find`, `position`) with a signed
    /// default (`-1`, an `int` value): the result is the WJ `int`, as in the interpreter. `??` desugars to
    /// `unwrap_or_else(|| d)`, so both spellings come through here. A non-negative literal default keeps the `usize`
    /// result. Type inference (the result is `int`) and codegen (the index widens to `i64`) both read this.
    pub(in crate::codegen::rust) fn signed_index_default(
        &self,
        arguments: &[(Option<String>, &'ast Expression<'ast>)],
        method: &str,
        recv_ty: Option<&Type>,
    ) -> Option<SignedIndexDefault<'ast>> {
        if arguments.len() != 1 {
            return None;
        }
        // the std declaration says whether `method` is the payload default (eager `T` or lazy `fn() -> T`)
        let lazy = self.declares_payload_default(recv_ty.map(peel_ref), method, true);
        if !lazy && !self.declares_payload_default(recv_ty.map(peel_ref), method, false) {
            return None;
        }
        let Some(Type::Option(payload)) = recv_ty.map(peel_ref) else { return None };
        if !crate::codegen::rust::type_casting::type_is_usize(payload) {
            return None;
        }
        let mut default = arguments[0].1;
        if lazy {
            let Expression::Closure { body, .. } = default else { return None };
            default = body;
        }
        let neg_literal = crate::type_inference::int_values::constant(default, &|_| None).filter(|n| *n < 0).and_then(|n| i64::try_from(n).ok());
        let inferred = self.infer_expression_type(default);
        // a bare literal keeps the `usize` result (`let i: usize = s.find(x) ?? 0`); only a non-literal `int` widens
        let signed = !matches!(default, Expression::Literal { .. }) && inferred.as_ref().is_some_and(crate::codegen::rust::type_casting::type_is_wj_int_formal);
        if neg_literal.is_none() && !signed {
            return None;
        }
        Some(SignedIndexDefault { lazy, default, neg_literal, is_i64: matches!(inferred, Some(Type::Int)) })
    }

    /// Widen the index of a `signed_index_default` call to `i64`, with the default at `i64`.
    pub(super) fn widen_index_option_for_signed_default(
        &mut self,
        arguments: &[(Option<String>, &'ast Expression<'ast>)],
        method: &str,
        recv_ty: Option<&Type>,
        obj_str: &mut String,
        args: &mut [String],
    ) {
        if args.len() != 1 {
            return;
        }
        let Some(d) = self.signed_index_default(arguments, method, recv_ty) else {
            self.write_plain_index_default(arguments, method, recv_ty, args);
            return;
        };
        let text = match d.neg_literal {
            Some(n) => format!("{n}_i64"),
            None => {
                let e = self.generate_expression(d.default);
                if d.is_i64 { e } else { format!("({e}) as i64") }
            }
        };
        obj_str.push_str(".map(|__i| __i as i64)");
        args[0] = if d.lazy { format!("|| {text}") } else { text };
    }

    /// The literal default of an index stays the `usize` that the index is, whatever the result goes into:
    /// `let i: int = xs.index_of(x).unwrap_or(9)`.
    fn write_plain_index_default(
        &self,
        arguments: &[(Option<String>, &'ast Expression<'ast>)],
        method: &str,
        recv_ty: Option<&Type>,
        args: &mut [String],
    ) {
        let is_index = matches!(recv_ty.map(peel_ref), Some(Type::Option(t)) if crate::codegen::rust::type_casting::type_is_usize(t));
        let (lazy, default) = match arguments {
            [(_, Expression::Closure { body, .. })] => (true, *body),
            [(_, default)] => (false, *default),
            _ => return,
        };
        let Expression::Literal { value: crate::parser::Literal::Int(n), .. } = default else { return };
        let open = if lazy { "|| " } else { "" };
        if is_index && args[0] == format!("{open}{n}_i64") && self.declares_payload_default(recv_ty.map(peel_ref), method, lazy) {
            args[0] = format!("{open}{n}_usize");
        }
    }

    /// `Option<&T>.unwrap_or(default)`: the default has the owned element type. Lookups yield `Option<&T>`; a Copy `T`
    /// is copied out (`.copied()`) when the default is by value, with the literal at `T`'s width, and a string-literal default stays `&str` for
    /// `Option<&String>`/`Option<&str>`. Also: `Ord::cmp`/`partial_cmp` take `&Self`, so the borrow is never stripped.
    pub(super) fn lower_option_default_and_cmp(
        &self,
        object: &Expression<'ast>,
        method: &str,
        recv_ty: Option<&Type>,
        obj_str: &mut String,
        args: &mut [String],
    ) {
        // a program's own type that declares the method takes its own parameters
        let own_method = match recv_ty {
            Some(Type::Custom(n)) => self.user_declared_struct_names.contains(n) && self.lookup_method_signature(n, method).is_some(),
            _ => false,
        };
        if matches!(method, "cmp" | "partial_cmp") && args.len() == 1 && !args[0].starts_with('&') && !own_method {
            args[0] = format!("&{}", args[0]);
        }
        // `r ?? default` desugars to `unwrap_or_else(|| default)`; a `Result` passes the error to the closure.
        if args.len() == 1
            && args[0].starts_with("|| ")
            && matches!(recv_ty, Some(Type::Result(..)))
            && self.declares_payload_default(recv_ty, method, true)
        {
            args[0].replace_range(..2, "|_|");
        }
        // `x ?? d` desugars to `unwrap_or_else(|| d)` (or `unwrap_or(d)`): both read the receiver by the one
        // decision below, so `??` emits what `unwrap_or` emits in the same position.
        let lazy = args.len() == 1 && self.declares_payload_default(recv_ty.map(peel_ref), method, true);
        if (lazy || (args.len() == 1 && self.declares_payload_default(recv_ty.map(peel_ref), method, false)))
            && (self.read_payload_default_receiver_by_value(object, recv_ty, obj_str) || lazy) {
                return;
            }
        // `it.next()` on a synthetic `Vec<&T>` iterator type is `Option<&T>`.
        let derived = match object {
            Expression::MethodCall { object: it, method: m, .. }
                if matches!(m.as_str(), "next" | "last" | "nth" | "next_back") =>
            {
                match self.infer_expression_type(it) {
                    Some(Type::Vec(item)) => Some(Type::Option(item)),
                    _ => None,
                }
            }
            _ => None,
        };
        if args.len() != 1 || !self.declares_payload_default(recv_ty.or(derived.as_ref()), method, false) {
            return;
        }
        let Some(Type::Option(inner)) = recv_ty.or(derived.as_ref()) else { return };
        let Type::Reference(pointee) = inner.as_ref() else { return };
        let is_text = matches!(pointee.as_ref(), Type::String)
            || matches!(pointee.as_ref(), Type::Custom(n) if n == "String" || n == "str" || n == "string");
        if is_text {
            let lit = args[0].strip_prefix("String::from(").and_then(|r| r.strip_suffix(')'));
            if let Some(lit) = lit.filter(|l| l.starts_with('"')) {
                args[0] = lit.to_string();
            }
        } else if self.is_type_copy(pointee) {
            // An explicit `unwrap_or(&0)` keeps the reference result (`Option<&T>::unwrap_or(&T)`);
            // copying the receiver there would make the `&0` default a type error.
            let by_ref = args[0].starts_with('&');
            if !by_ref
                && !obj_str.ends_with(".copied()") && !obj_str.ends_with(".cloned()") {
                obj_str.push_str(".copied()");
            }
            let width = match pointee.as_ref() {
                Type::Custom(w) | Type::Parameterized(w, _) => Some(w.as_str()),
                Type::Int => Some("i64"),
                _ => None,
            };
            let (prefix, lit) = if by_ref { ("&", &args[0][1..]) } else { ("", &args[0][..]) };
            for suffix in ["_i32", "_i64"] {
                if let (Some(w), Some(d)) = (width, lit.strip_suffix(suffix)) {
                    if !d.trim_start_matches('-').is_empty() && d.trim_start_matches('-').chars().all(|c| c.is_ascii_digit()) {
                        let fixed = format!("{prefix}{d}_{w}");
                        args[0] = fixed;
                        break;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn v() -> Type {
        Type::Vec(Box::new(Type::Custom("i32".into())))
    }
    #[test]
    fn vec_map_needs_iter() {
        assert!(needs_iter_prefix(Some(&v()), "map", "xs"));
        assert!(needs_iter_prefix(Some(&Type::Reference(Box::new(v()))), "filter", "xs"));
    }
    #[test]
    fn non_adapters_and_iterators_untouched() {
        assert!(!needs_iter_prefix(Some(&v()), "push", "xs"));
        assert!(!needs_iter_prefix(Some(&v()), "map", "xs.iter()"));
        assert!(!needs_iter_prefix(Some(&Type::Option(Box::new(v()))), "map", "o"));
        assert!(!needs_iter_prefix(None, "map", "xs"));
    }
}
