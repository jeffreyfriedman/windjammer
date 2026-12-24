//! Rust lowering of the enumerable collection surface (ADR-0018 feature 1).
//!
//! The surface table (`crate::stdlib_surface::enumerable`) names the runtime method; this module only renames the
//! call and inlines the std-only runtime source (`crates/windjammer-runtime/src/enumerable.rs`) as
//! `mod wj_enumerable`, so generated crates need no dependency. Ownership of the arguments is decided upstream
//! (the closure is an ordinary closure); nothing here inspects argument types.

use crate::codegen::rust::CodeGenerator;
use crate::parser::{Expression, Type};
use crate::stdlib_surface::enumerable::{self, Ret};

const RUNTIME_SOURCE: &str = include_str!("../../../crates/windjammer-runtime/src/enumerable.rs");
/// The std float `sum()` (one implementation, also included by the interpreter): `iter.sum()` is
/// `WjSumProbe(iter).wj_sum()`.
const FLOAT_SUM_SOURCE: &str = include_str!("../../../crates/windjammer-runtime/src/float_sum.rs");
/// The module name of `FLOAT_SUM_SOURCE` in a generated crate (the enumerable runtime refers to it as a sibling).
pub(super) const FLOAT_SUM_MODULE: &str = "wj_float_sum";

/// `#[allow(..)] mod NAME { .. }`: a runtime source without its unit tests.
fn inline_source(name: &str, source: &str) -> String {
    let src = source.split("#[cfg(test)]").next().unwrap_or(source);
    format!("#[allow(dead_code, clippy::all)]\nmod {name} {{\n{src}}}\n")
}

/// `mod wj_enumerable { .. }`: the runtime source without its unit tests.
pub(super) fn inline_module() -> String {
    inline_source(enumerable::RUST_MODULE, RUNTIME_SOURCE)
}

/// `mod wj_float_sum { .. }`: the correctly rounded float sum.
pub(super) fn inline_float_sum_module() -> String {
    inline_source(FLOAT_SUM_MODULE, FLOAT_SUM_SOURCE)
}

fn element_type(recv: &Type) -> Option<Type> {
    match recv {
        Type::Vec(t) | Type::Array(t, _) => Some((**t).clone()),
        Type::Reference(t) | Type::MutableReference(t) => element_type(t),
        Type::Parameterized(n, args)
            if matches!(n.as_str(), "Vec" | "HashSet" | "BTreeSet" | "VecDeque") =>
        {
            args.first().cloned()
        }
        _ => None,
    }
}

fn map_of(k: Type, v: Type) -> Type {
    Type::Parameterized("HashMap".to_string(), vec![k, v])
}

/// Result type of a surface method on a receiver of type `recv` (`None` when it depends on a closure's result
/// type, which the solver/rustc infer).
pub(super) fn surface_return_type(m: &enumerable::Method, recv: &Type) -> Option<Type> {
    let t = element_type(recv)?;
    let list = Type::Vec(Box::new(t.clone()));
    let int = Type::Custom("i64".to_string());
    Some(match m.ret {
        Ret::GroupMap => map_of(Type::Infer, list),
        Ret::CountMap => map_of(Type::Infer, int),
        Ret::TallyMap => map_of(t, int),
        Ret::List => list,
        Ret::F32List => Type::Vec(Box::new(Type::Custom("f32".to_string()))),
        Ret::ListOfLists => Type::Vec(Box::new(list)),
        Ret::ListPair => Type::Tuple(vec![list.clone(), list]),
        Ret::IndexOpt => Type::Option(Box::new(Type::Custom("usize".to_string()))),
        Ret::Unit => Type::Tuple(vec![]),
        Ret::ClosureResult | Ret::ClosureList => return None,
    })
}

impl<'ast> CodeGenerator<'ast> {
    /// The Rust method name for `recv.method(args)`: the runtime name when `method` is a surface method the
    /// receiver's own type does not define.
    pub(in crate::codegen::rust) fn enumerable_rust_name(
        &mut self,
        receiver_type: Option<&str>,
        method: &str,
        argc: usize,
    ) -> Option<&'static str> {
        let m = enumerable::lookup(method, argc)?;
        if self.receiver_defines_method(receiver_type, method) {
            return None;
        }
        self.uses_enumerable = true;
        Some(m.rust)
    }

    /// Append the inlined enumerable runtime (and its `use`) when this file called a surface method, and the float
    /// sum runtime when it called `sum()` or the enumerable runtime (whose `sum_by` adds through it).
    pub(in crate::codegen::rust) fn with_enumerable_runtime(
        &self,
        mut body: String,
        imports: &mut String,
    ) -> String {
        if self.uses_enumerable {
            imports.push_str(&format!(
                "#[allow(unused_imports)]\nuse self::{}::*;\n",
                enumerable::RUST_MODULE
            ));
            body = format!("{body}\n{}", inline_module());
        }
        if self.uses_enumerable || self.uses_float_sum {
            imports.push_str(&format!(
                "#[allow(unused_imports)]\nuse self::{FLOAT_SUM_MODULE}::{{WjSumFloat, WjSumProbe, WjSumStd}};\n"
            ));
            body = format!("{body}\n{}", inline_float_sum_module());
        }
        body
    }

    /// Whether `recv.sum()` / `recv.sum::<T>()` goes through the std float sum (`float_sum.rs`): any receiver whose
    /// own type does not define `sum`, unless a turbofish names a type that is not a float. The emitted call is
    /// [`Self::wrap_float_sum`]; rustc then picks the correctly rounded sum when the items are floats and Rust's own
    /// `Sum` otherwise (integers, durations, user types).
    pub(in crate::codegen::rust) fn float_sum_applies(
        &self,
        receiver_type: Option<&str>,
        method: &str,
        type_args: &Option<Vec<Type>>,
        argc: usize,
    ) -> bool {
        if method != enumerable::SUM_METHOD || argc != 0 || self.receiver_defines_method(receiver_type, method) {
            return false;
        }
        if receiver_type.is_some_and(|t| self.lookup_struct_field_types(t).is_some()) {
            return false;
        }
        match type_args {
            None => true,
            Some(ts) => matches!(ts.as_slice(), [t] if crate::codegen::rust::type_classification_utilities::is_float_type(t)),
        }
    }

    /// `ITER.sum()` (as emitted) is `WjSumProbe(ITER).wj_sum()`: the float items' sum is decided by the item type
    /// (`float_sum.rs`, "Compiled programs"), so a float turbofish is dropped. Any other shape is left as emitted.
    pub(in crate::codegen::rust) fn wrap_float_sum(&mut self, emitted: String) -> String {
        let Some(open) = emitted.strip_suffix("()") else { return emitted };
        let dot_sum = format!(".{}", enumerable::SUM_METHOD);
        let recv = match open.rfind(&dot_sum) {
            Some(i) if open[i + dot_sum.len()..].is_empty() => &open[..i],
            _ => return emitted,
        };
        if recv.is_empty() {
            return emitted;
        }
        self.uses_float_sum = true;
        format!("WjSumProbe({recv}).wj_sum()")
    }

    /// `a?.b` on the Rust backend: the Option-or-Result choice needs the IR solver's receiver type (ADR-0018 status,
    /// convergence C2), so the program is rejected loudly instead of silently getting `?` semantics.
    pub(in crate::codegen::rust) fn unsupported_optional_chain(&self) -> String {
        let msg = "optional chaining `?.` is not supported by the Rust backend yet (it needs the IR solver's receiver type)".to_string();
        let mut errors = self.boundary_signature_errors.borrow_mut();
        if !errors.contains(&msg) {
            errors.push(msg);
        }
        "unreachable!()".to_string()
    }

    /// Type of `x[i]`: the value type for maps (`m[&k]`), else the element type.
    pub(in crate::codegen::rust) fn indexed_type(container: &Type) -> Option<Type> {
        if let Type::Parameterized(n, params) = container {
            if matches!(n.as_str(), "HashMap" | "BTreeMap") && params.len() == 2 {
                return Some(params[1].clone());
            }
        }
        Self::peeled_collection_element_type(container).cloned()
    }

    /// Static type of `object.method(args)` when `method` is a surface method (for map indexing, `len`, ...).
    pub(in crate::codegen::rust) fn enumerable_call_type(&self, call: &Expression) -> Option<Type> {
        let Expression::MethodCall {
            object,
            method,
            arguments,
            ..
        } = call
        else {
            return None;
        };
        if method == crate::parser::optional_chain::OPT_CHAIN {
            return self.opt_chain_type(object, arguments);
        }
        if let Some(t) = self.thread_call_type(object, method, arguments) {
            return Some(t);
        }
        // `map.get(k).unwrap_or("")` is an owned copy of the stored value
        if let Some(owned) = self.ref_default_call_type(object, method, arguments) {
            return Some(owned);
        }
        let m = enumerable::lookup(method, arguments.len())?;
        let recv_name = self.infer_type_name(object);
        if self.receiver_defines_method(recv_name.as_deref(), method) {
            return None;
        }
        surface_return_type(m, &self.infer_expression_type(object)?)
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// `thread::spawn(|| body)` is a `JoinHandle` of the body's type, and `handle.join()` is a `Result` of it:
    /// the value a spawned closure returns keeps its type (`served.unwrap_or_else(|_| ..)` needs the `Result`).
    fn thread_call_type(&self, object: &Expression<'ast>, method: &str, arguments: &[(Option<String>, &'ast Expression<'ast>)]) -> Option<Type> {
        match (method, object) {
            ("spawn", Expression::Identifier { name, .. }) if name == "thread" => {
                let (_, Expression::Closure { body, .. }) = arguments.first()? else { return None };
                Some(Type::Parameterized(crate::type_classification::JOIN_HANDLE.to_string(), vec![self.infer_expression_type(body)?]))
            }
            ("join", _) if arguments.is_empty() => match self.infer_expression_type(object)? {
                Type::Parameterized(n, args) if n == crate::type_classification::JOIN_HANDLE && args.len() == 1 => {
                    Some(Type::Result(Box::new(args[0].clone()), Box::new(Type::String)))
                }
                _ => None,
            },
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn inlined_module_has_no_tests_and_both_traits() {
        let m = super::inline_module();
        assert!(m.starts_with("#[allow(dead_code, clippy::all)]\nmod wj_enumerable {"));
        assert!(m.contains("pub trait WjIterExt") && m.contains("pub trait WjCollExt"));
        assert!(!m.contains("mod tests"));
    }

    #[test]
    fn inlined_float_sum_has_the_iterator_trait_and_no_tests() {
        let m = super::inline_float_sum_module();
        assert!(m.starts_with("#[allow(dead_code, clippy::all)]\nmod wj_float_sum {"));
        assert!(m.contains("pub struct WjSumProbe") && m.contains("pub trait WjSumStd") && m.contains("pub fn sum_f64") && m.contains("pub fn sum_f32"));
        assert!(!m.contains("mod tests"));
    }
}
