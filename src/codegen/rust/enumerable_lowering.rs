//! Rust lowering of the enumerable collection surface (ADR-0018 feature 1).
//!
//! The surface table (`crate::stdlib_surface::enumerable`) names the runtime method; this module only renames the
//! call and inlines the std-only runtime source (`crates/windjammer-runtime/src/enumerable.rs`) as
//! `mod wj_enumerable`, so generated crates need no dependency. Ownership of the arguments is decided upstream
//! (the closure is an ordinary closure); nothing here inspects argument types.

use crate::codegen::rust::CodeGenerator;
use crate::embedded_assets;
use crate::parser::{Expression, Type};
use crate::stdlib_surface::enumerable::{self, Ret};

/// `mod wj_enumerable { .. }`: the runtime source without its unit tests.
pub(super) fn inline_module() -> String {
    let source = embedded_assets::text(embedded_assets::Asset::RuntimeCrate, "src/enumerable.rs")
        .expect("the embedded runtime has enumerable.rs");
    let src = source.split("#[cfg(test)]").next().unwrap_or(source);
    format!(
        "#[allow(dead_code, clippy::all)]\nmod {} {{\n{}}}\n",
        enumerable::RUST_MODULE,
        src
    )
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

    /// Append the inlined enumerable runtime (and its `use`) when this file called a surface method.
    pub(in crate::codegen::rust) fn with_enumerable_runtime(
        &self,
        body: String,
        imports: &mut String,
    ) -> String {
        if !self.uses_enumerable {
            return body;
        }
        imports.push_str(&format!(
            "#[allow(unused_imports)]\nuse self::{}::*;\n",
            enumerable::RUST_MODULE
        ));
        format!("{body}\n{}", inline_module())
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
}
