//! Std-method idioms an agent writes first: the call-site fixups that make them compile.

use crate::parser::*;

use crate::codegen::rust::collection_detection::peel_type_reference;
use crate::codegen::rust::types::is_windjammer_text_type;
use crate::codegen::rust::CodeGenerator;
use crate::type_classification::{iterator_item, ITERATOR_TYPE_NAME};

impl<'ast> CodeGenerator<'ast> {
    /// Adjust receiver/argument text for `cmp(&x)`, `get(..).unwrap_or(0)`, `unwrap_or(&0)`,
    /// `lines().next().unwrap_or("0")` and direct iterator adapters on collections.
    pub(super) fn mc_fix_std_idiom_call(
        &mut self,
        object: &Expression<'ast>,
        method: &str,
        arguments: &[(Option<String>, &'ast Expression<'ast>)],
        obj_str: &mut String,
        args: &mut [String],
    ) -> Option<String> {
        if let Some(lowered) = self.mc_lower_string_vec_contains(object, method, arguments, obj_str, args) {
            return Some(lowered);
        }
        if let Some(lowered) = self.mc_lower_text_option_copy(object, method, args, obj_str) {
            return Some(lowered);
        }
        if let Some(lowered) = self.mc_lower_ref_text_option_default(object, method, arguments, args, obj_str) {
            return Some(lowered);
        }
        // `map_err(|_| "literal")` into a `Result<_, string>`: the error is an owned `String`
        if method == "map_err" && args.len() == 1 {
            if let Some((_, Expression::Closure { body: Expression::Literal { value: Literal::String(_), .. }, .. })) = arguments.first() {
                if args[0].ends_with('"') {
                    args[0].push_str(".to_string()");
                }
            }
        }
        // `entry(key)` takes the key by value: a text key that is a borrowed slice becomes an owned `String`
        if method == "entry" && args.len() == 1 && args[0].chars().all(|c| c.is_alphanumeric() || c == '_') {
            if let Some((_, key)) = arguments.first() {
                if matches!(key, Expression::Identifier { .. })
                    && (self.expression_produces_str_ref(key)
                        || matches!(key, Expression::Identifier { name, .. } if self.idiom.str_slice_loop_vars.contains(name))
                        || self.infer_expression_type(key).is_some_and(|t| matches!(&t, Type::Reference(p) if crate::codegen::rust::types::is_windjammer_text_type(p))))
                {
                    args[0].push_str(".to_string()");
                }
            }
        }
        // `opt.unwrap_or(&0)`: a literal behind an explicit `&` is a reference default (`Option<&T>`
        // from `map.get(k)`); the by-value call-site rules must not strip it.
        if matches!(method, "cmp" | "partial_cmp" | "eq" | "ne" | "lt" | "le" | "gt" | "ge")
            && args.len() == 1
        {
            // The comparison methods take `&Self`: an explicit `&` is the argument, not a hint.
            if let Some((_, Expression::Unary { op: UnaryOp::Ref, .. })) = arguments.first() {
                if !args[0].starts_with('&') {
                    // D-CLONE-REDUNDANT: borrowing needs no copy (`&a.1`, not `&a.1.clone()`).
                    let place = args[0].strip_suffix(".clone()").unwrap_or(&args[0]).to_string();
                    args[0] = format!("&{place}");
                }
            }
        }
        // `map.get(k).unwrap_or(0)` (read the element by value) is lowered once, from the receiver's
        // `Option<&T>` type, in `idiom_lowering::lower_option_default_and_cmp`.
        // `opt.unwrap_or("lit")` on an `Option<&str>` (`lines().next()`, `split(..).next()`): the default
        // stays `&str`; coercing the literal to an owned `String` is a type error there.
        if method == "unwrap_or" && args.len() == 1 {
            if let Some((_, Expression::Literal { value: Literal::String(_), .. })) = arguments.first() {
                let recv_is_str_ref = obj_str.contains(".lines()")
                    || obj_str.contains(".split_whitespace()")
                    || self.infer_expression_type(object).is_some_and(|t| {
                        matches!(&t, Type::Option(inner)
                            if matches!(&**inner, Type::Reference(i) if matches!(&**i, Type::Custom(n) if n == "str") || matches!(&**i, Type::String)))
                    })
                    || Self::receiver_is_text_iterator_next(self, object);
                if recv_is_str_ref {
                    // the default is the bare literal, not an owned copy of it
                    if let (Some(open), Some(close)) = (args[0].find('"'), args[0].rfind('"')) {
                        args[0] = args[0][open..=close].to_string();
                    }
                }
            }
            if let Some((_, Expression::Unary { op: UnaryOp::Ref, operand, .. })) = arguments.first() {
                if matches!(&**operand, Expression::Literal { .. }) && !args[0].starts_with('&') {
                    args[0] = format!("&{}", args[0]);
                }
            }
        }
        // `strings.chars(t).collect()`: the runtime returns the pieces as a `Vec`, which is
        // not an iterator; the interpreter's value is.
        if method == "collect" && args.is_empty() {
            if let Expression::MethodCall { object: module, method: producer, .. } = object {
                if matches!(&**module, Expression::Identifier { name, .. } if name == "strings")
                    && matches!(producer.as_str(), "chars" | "split" | "split_lines" | "split_whitespace")
                    && !obj_str.ends_with(".into_iter()")
                {
                    obj_str.push_str(".into_iter()");
                }
            }
        }
        let inferred_receiver_ty = self.infer_expression_type(object);
        // Direct iteration: `v.map(f)` / `v.filter(p)` on a collection is `v.iter().map(f)` in Rust
        // (`.iter()` is never written in Windjammer). Only names a Vec/slice/map/set does not define.
        if Self::is_direct_iterator_adapter(method)
            && !Self::receiver_text_is_iterator(obj_str)
            && !self.is_text_piece_local(object)
            && (Self::is_collection_literal_expr(object)
                || inferred_receiver_ty.as_ref().is_some_and(Self::type_is_iterable_collection))
        {
            *obj_str = format!("{}.iter()", *obj_str);
        }
        None
    }

    /// Comparator and key closures (`sort_by(|a, b| ..)`) receive `&T`: while the closure is generated its
    /// parameters are references, so a map lookup keyed by one passes it as is (`totals.get(a)`).
    pub(super) fn mark_ref_closure_params(&mut self, method: &str, arg: &Expression<'ast>) -> Vec<String> {
        let Expression::Closure { parameters, .. } = arg else { return Vec::new() };
        if !matches!(method, "sort_by" | "sort_unstable_by" | "sort_by_key" | "sort_unstable_by_key" | "binary_search_by") {
            return Vec::new();
        }
        let names: Vec<String> = parameters.iter().map(|p| Self::closure_param_binding_name(p)).collect();
        names.into_iter().filter(|n| self.idiom.ref_closure_params.insert(n.clone())).collect()
    }

    /// A comparator parameter is already `&T`: passed as a call argument it stays as it is (`totals.get(a)`),
    /// whatever borrow the signature-driven stages put in front of it.
    pub(super) fn unborrow_ref_closure_args(&self, arguments: &[(Option<String>, &'ast Expression<'ast>)], mut args: Vec<String>) -> Vec<String> {
        for (arg, (_, expr)) in args.iter_mut().zip(arguments) {
            if matches!(expr, Expression::Identifier { name, .. } if self.idiom.ref_closure_params.contains(name.as_str())) {
                if let Some(rest) = arg.strip_prefix('&').filter(|r| !r.starts_with("mut ")) {
                    *arg = rest.to_string();
                }
            }
        }
        args
    }

    /// Undo the per-closure parameter marks: the borrowed-iterator names and the `&T` comparator names.
    pub(super) fn release_closure_param_marks(&mut self, borrowed: &[String], refs: &[String]) {
        borrowed.iter().for_each(|p| { self.borrowed_iterator_vars.remove(p); });
        refs.iter().for_each(|n| { self.idiom.ref_closure_params.remove(n); });
    }

    /// `text.split(..).next()` (also `nth`, `last`, through adapters): an `Option<&str>`.
    pub(in crate::codegen::rust) fn is_text_slice_option(expr: &Expression<'ast>) -> bool {
        fn splits(e: &Expression<'_>) -> bool {
            match e {
                Expression::MethodCall { object, method, .. } => {
                    matches!(
                        method.as_str(),
                        "split" | "rsplit" | "lines" | "split_whitespace" | "split_terminator" | "splitn" | "rsplitn"
                            | "split_ascii_whitespace"
                    ) || splits(object)
                }
                _ => false,
            }
        }
        matches!(expr, Expression::MethodCall { object, method, .. }
            if matches!(method.as_str(), "next" | "nth" | "last" | "next_back") && splits(object))
    }

    /// `.copied()` / `.cloned()` on an option of string slices (`s.split(" ").next()`, a local of type
    /// `Option<&str>`): a piece of text is already a value in Windjammer (the interpreter treats both as the
    /// identity) and Rust has no `Option<&str>::copied`.
    fn mc_lower_text_option_copy(
        &self,
        object: &Expression<'ast>,
        method: &str,
        args: &[String],
        obj_str: &str,
    ) -> Option<String> {
        if !matches!(method, "copied" | "cloned") || !args.is_empty() {
            return None;
        }
        let slice_option = matches!(self.infer_expression_type(object),
            Some(Type::Option(inner)) if matches!(inner.as_ref(), Type::Reference(p) if matches!(p.as_ref(), Type::Custom(n) if n == "str")));
        let known_slice = slice_option
            || self.receiver_is_text_iterator_next(object)
            || Self::is_text_slice_option(object)
            || matches!(object, Expression::Identifier { name, .. } if self.idiom.text_option_locals.contains(name));
        known_slice.then(|| obj_str.to_string())
    }

    /// `Vec<string>.contains(x)` with a text argument (`&str` formal, literal, `String`): `Vec<String>::contains`
    /// only accepts `&String`, so compare elements by value: `v.iter().any(|m| *m == *x)`.
    fn mc_lower_string_vec_contains(
        &self,
        object: &Expression<'ast>,
        method: &str,
        arguments: &[(Option<String>, &'ast Expression<'ast>)],
        obj_str: &str,
        args: &[String],
    ) -> Option<String> {
        if method != "contains" || arguments.len() != 1 || args.len() != 1 {
            return None;
        }
        let recv_ty = self.infer_expression_type(object)?;
        if !self.type_is_string_element_vec(&recv_ty) {
            return None;
        }
        let arg_expr = arguments[0].1;
        let arg_is_text = matches!(arg_expr, Expression::Literal { value: crate::parser::Literal::String(_), .. })
            || self.infer_expression_type(arg_expr).is_some_and(|t| {
                crate::codegen::rust::types::is_windjammer_text_type(
                    crate::codegen::rust::collection_detection::peel_type_reference(&t),
                )
            });
        if !arg_is_text {
            return None;
        }
        let mut x = args[0].trim();
        while let Some(rest) = x.strip_prefix('&') {
            x = rest.trim_start();
        }
        let x = x.strip_suffix(".to_string()").unwrap_or(x);
        // A list literal (or a local holding one) is an array of `&str`: its elements are slices, so both sides
        // are compared as `str`. A `Vec<String>` holds `String` elements: `*m` is the `String`.
        let slice_elements = matches!(object, Expression::Array { .. }) || matches!(recv_ty, Type::Array(..));
        if slice_elements {
            return Some(format!("{obj_str}.iter().any(|m| **m == *{x})"));
        }
        Some(format!("{obj_str}.iter().any(|m| *m == *{x})"))
    }

    /// The owned copy of a borrowed view passed to an owned slot (`toks.push(s[i..j])` into `Vec<string>`), when the
    /// core surface declares the call a view: a text view (`&str`) is copied with `.to_string()`, a sequence result
    /// printed borrowed (`&v[a..b]`, a slice) with `.to_vec()`. `None` for anything else (it is cloned).
    pub(in crate::codegen::rust) fn owned_copy_of_view_arg(&self, arg: &Expression<'ast>, emitted: &str) -> Option<String> {
        let Expression::MethodCall { object, method, type_args, .. } = arg else { return None };
        let base = emitted.strip_prefix('&').filter(|b| !b.starts_with("mut "))?;
        let ret = self
            .infer_expression_type(object)
            .and_then(|recv| self.core_surface().method_signature(&recv, method, type_args.as_deref().unwrap_or(&[])))
            .and_then(|sig| sig.ret)?;
        match ret {
            Type::Reference(inner) if crate::codegen::rust::types::is_windjammer_text_type(&inner) => Some(format!("{base}.to_string()")),
            Type::Vec(_) => Some(format!("{base}.to_vec()")),
            _ => None,
        }
    }

    /// Is `object.method(a, b)` the range index `object[a..b]`? The parser lowers the range index to a two-argument call
    /// of `SLICE_SUGAR_METHOD`; a receiver whose own type declares a method of that name is calling that method.
    pub(in crate::codegen::rust) fn is_slice_sugar(&self, object: &Expression<'ast>, method: &str, argc: usize) -> bool {
        argc == 2 && method == crate::parser::SLICE_SUGAR_METHOD && {
            let receiver = self.mc_infer_method_receiver_type_name(object).or_else(|| self.infer_type_name(object));
            !self.receiver_defines_method(receiver.as_deref(), method)
        }
    }

    /// Is `expr` itself a range index (`x[a..b]`)?
    pub(in crate::codegen::rust) fn expr_is_slice_sugar(&self, expr: &Expression<'ast>) -> bool {
        matches!(expr, Expression::MethodCall { object, method, arguments, .. } if self.is_slice_sugar(object, method, arguments.len()))
    }

    /// `x[a..b]` (desugared to `.slice(a, b)`): bounds are `usize`, so bare non-negative literals and
    /// `as usize` for other integers.
    pub(super) fn mc_slice_expr(
        &self,
        obj_str: &str,
        args: &[String],
        arguments: &[(Option<String>, &'ast Expression<'ast>)],
    ) -> String {
        // Slice bounds are `usize`: bare non-negative literals, `as usize` for other integers.
        let mut bounds = args.to_vec();
        for (i, bound) in bounds.iter_mut().enumerate() {
            if let Some((_, arg_expr)) = arguments.get(i) {
                match arg_expr {
                    Expression::Literal { value: Literal::Int(n), .. } if *n >= 0 => {
                        *bound = n.to_string();
                    }
                    other => self.maybe_cast_index_to_usize(bound, other),
                }
            }
        }
        format!("&{}[{}..{}]", obj_str, bounds[0], bounds[1])
    }

    /// Iterator-only methods (no inherent `Vec`/slice/map/set method of the same name).
    pub(in crate::codegen::rust) fn is_direct_iterator_adapter(method: &str) -> bool {
        matches!(
            method,
            "map" | "filter" | "filter_map" | "flat_map" | "zip" | "take" | "skip" | "any" | "all"
                | "sum" | "product" | "count" | "fold" | "position" | "find" | "find_map"
                | "max_by_key" | "min_by_key" | "max_by" | "min_by" | "partition" | "unzip"
                | "chain" | "take_while" | "skip_while" | "for_each" | "step_by" | "rev"
                | "cloned" | "copied" | "flatten" | "inspect" | "scan" | "reduce"
        )
    }

    /// What `receiver.method(..)` takes when it is declared to give an iterator (`text.lines()`, `it.map(f)`).
    fn declared_iterator_params(&self, receiver: &Type, method: &str) -> Option<Vec<Type>> {
        let sig = self.core_surface().method_signature(receiver, method, &[])?;
        sig.ret.as_ref().and_then(iterator_item).is_some().then_some(sig.params)
    }

    /// The pieces of a text (`text.lines()`, `text.split(sep)`), or lazy adapters over them: `Some(true)` when a pattern
    /// splits it, whose text the pieces borrow; `None` when `value` is anything else.
    pub(in crate::codegen::rust) fn lazy_text_pieces(&self, value: &Expression<'ast>) -> Option<bool> {
        let Expression::MethodCall { object, method, .. } = value else { return None };
        self.text_split(object, method).or_else(|| {
            let by_pattern = self.lazy_text_pieces(object)?;
            self.declared_iterator_params(&Type::Parameterized(ITERATOR_TYPE_NAME.to_string(), vec![Type::Infer]), method).map(|_| by_pattern)
        })
    }

    /// Is `e` a local bound to such pieces (`let words = text.split(" ")`)?
    pub(super) fn is_text_piece_local(&self, e: &Expression<'ast>) -> bool {
        matches!(e, Expression::Identifier { name, .. } if self.idiom.text_piece_locals.contains(name))
    }

    /// `Some(..)` when `object` is a text and `method` gives its pieces: `true` when it takes the pattern to split by.
    fn text_split(&self, object: &Expression<'ast>, method: &str) -> Option<bool> {
        let ty = self.infer_expression_type(object)?;
        let text = peel_type_reference(&ty);
        if !is_windjammer_text_type(text) {
            return None;
        }
        Some(!self.declared_iterator_params(text, method)?.is_empty())
    }

    /// A pattern built on the spot (`text.split("<${tag}>")`) stays an argument, where it lives as long as the statement: the
    /// pieces borrow it, and would outlive a local of a block around the call. Whether the call is such a split.
    pub(super) fn keep_split_pattern_in_place(&self, object: &Expression<'ast>, method: &str, args: &mut [String]) -> bool {
        let split = self.text_split(object, method) == Some(true);
        if split {
            args.iter_mut().filter(|a| a.starts_with("format!(")).for_each(|a| a.insert(0, '&'));
        }
        split
    }

    /// `it.next()` where `it` was bound to a `lines()` / `split(..)` / `split_whitespace()` iterator.
    fn receiver_is_text_iterator_next(&self, object: &Expression<'ast>) -> bool {
        let Expression::MethodCall { object: inner, method, .. } = object else {
            return false;
        };
        if method != "next" {
            return false;
        }
        match &**inner {
            Expression::Identifier { name, .. } => self.idiom.text_iterator_locals.contains(name),
            Expression::MethodCall { method: m, .. } => {
                matches!(m.as_str(), "lines" | "split" | "split_whitespace")
            }
            _ => false,
        }
    }

    fn receiver_text_is_iterator(obj_str: &str) -> bool {
        const ITER_SUFFIXES: &[&str] = &[
            ".iter()", ".iter_mut()", ".into_iter()", ".chars()", ".bytes()", ".lines()",
            ".keys()", ".values()", ".drain(..)", ".split_whitespace()",
        ];
        ITER_SUFFIXES.iter().any(|s| obj_str.ends_with(s))
            || (obj_str.ends_with(')')
                && [".map(", ".filter(", ".enumerate(", ".zip(", ".rev(", ".take(", ".skip(",
                    ".chain(", ".cloned(", ".copied(", ".filter_map(", ".flat_map(", ".peekable(",
                    ".take_while(", ".skip_while(", ".step_by(", ".windows(", ".chunks(", ".split("]
                    .iter()
                    .any(|m| obj_str.contains(m)))
    }

    pub(super) fn is_collection_literal_expr(object: &Expression<'_>) -> bool {
        matches!(object, Expression::Array { .. })
            || matches!(object, Expression::MacroInvocation { name, .. } if name == "vec")
    }

    pub(in crate::codegen::rust) fn type_is_iterable_collection(ty: &Type) -> bool {
        match ty {
            Type::Vec(_) | Type::Array(..) => true,
            Type::Reference(inner) | Type::MutableReference(inner) => Self::type_is_iterable_collection(inner),
            Type::Parameterized(name, _) | Type::Custom(name) => {
                let leaf = crate::type_classification::type_name_leaf(name);
                matches!(leaf, "Vec" | "VecDeque" | "HashSet" | "BTreeSet" | "HashMap" | "BTreeMap")
            }
            _ => false,
        }
    }

    /// `k` is an owned `String` local (`let k = "x"`), not yet a reference in the emitted Rust: an explicit
    /// `&k` collection-key argument must keep its `&` (`map.get(&k)`).
    pub(in crate::codegen::rust) fn is_owned_text_local(&self, operand: &Expression<'ast>) -> bool {
        let Expression::Identifier { name, .. } = operand else {
            return false;
        };
        let is_rust_ref = self.identifier_already_ref(name)
            || self.emitted_rust_ref_formals.contains(name.as_str())
            || self.str_ref_optimized_params.contains(name.as_str())
            || self.inferred_borrowed_params.contains(name.as_str())
            || self.borrowed_iterator_vars.contains(name);
        !is_rust_ref
            && self
                .local_var_types
                .get(name.as_str())
                .is_some_and(crate::codegen::rust::types::is_windjammer_text_type)
    }
}
