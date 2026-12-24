//! Parameter types of an iterator adapter's closure, from the adapter's declaration in `std/rust_core.wji`.
//!
//! `v.map(|x| ..)` on a list becomes `v.iter().map(..)`: `Vec::iter` is declared `-> Iterator<&T>`, so the
//! iterator's item is `&T`, and `Iterator::map` declares its closure `fn(T) -> U` over that item: `x: &T`.
//! `Iterator::filter` and `find` declare `fn(&T) -> bool`, one reference more: `n: &&T`. An explicit chain
//! (`v.iter().filter(..).find(..)`) is typed call by call through the declared results. The depth is recorded
//! so that the operators in the closure's body dereference the parameter down to its value (`**n % 2`).

use crate::ir::stdlib_tables::{surface_type_name, CoreSurface, ITERATOR};
use crate::parser::{Expression, Type};
use crate::typing::core_surface::is_element_container;

use crate::codegen::rust::CodeGenerator;

const COLLECTION: &str = "Vec";
/// The borrowing iteration codegen inserts before an adapter on a collection (`v.map(f)` is `v.iter().map(f)`).
const INSERTED_ITERATION: &str = "iter";
/// The surface's text type, whose `chars` / `split` / `lines` produce iterators.
const TEXT: &str = "String";

/// What `bind_element_param_types` replaced, for `release_element_param_types`.
pub(in crate::codegen::rust) struct BoundParams {
    types: Vec<(String, Option<Type>)>,
    depths: Vec<(String, Option<usize>)>,
    unknown: Vec<(String, Option<String>)>,
}

/// What the receiver method's own declaration says about the closure it is handed.
#[derive(Debug, Clone, PartialEq)]
pub(in crate::codegen::rust) enum ClosureElement {
    /// The declared parameter types of the closure (`Option<T>::map`: `fn(T)`, an owned `T`; `Iterator::filter`
    /// over `Vec<T>::iter`: `fn(&&T)`).
    Declared(Vec<Type>),
    /// An iterator adapter whose item type cannot be resolved here: the element's references are unknown.
    UnknownIteratorElement,
    /// Not an iterator adapter and no surface declaration for the receiver: the closure takes what the callee declares.
    Undeclared,
}

fn is_iterator(t: &Type) -> bool {
    surface_type_name(t).is_some_and(|head| head.eq(ITERATOR))
}

/// A type with no generic left open (`Iterator<U>` after `map` is open: the closure's result decides `U`).
fn is_closed(t: &Type) -> bool {
    match t {
        Type::Generic(_) | Type::Infer => false,
        Type::Reference(x) | Type::MutableReference(x) | Type::Option(x) | Type::Vec(x) | Type::Array(x, _) => is_closed(x),
        Type::Result(a, b) => is_closed(a) && is_closed(b),
        Type::Parameterized(_, xs) | Type::Tuple(xs) => xs.iter().all(is_closed),
        _ => true,
    }
}

/// How many shared references wrap a type (`&&i64`: 2), and the type under them.
pub(in crate::codegen::rust) fn reference_depth(t: &Type) -> (usize, &Type) {
    match t {
        Type::Reference(inner) => {
            let (d, base) = reference_depth(inner);
            (d + 1, base)
        }
        other => (0, other),
    }
}

impl<'ast> CodeGenerator<'ast> {
    /// The Rust core surface (`std/rust_core.wji`): one parse per process, shared with the solver and the portable backends.
    pub(in crate::codegen::rust) fn core_surface(&self) -> &'static CoreSurface {
        crate::ir::stdlib_tables::shared_core_surface()
    }

    /// An integer receiver's method is declared by the core surface (`Integer<T>`: `rotate_left(n: u32)`): its parameter
    /// widths come from that declaration, not from a same-named method of another type (`Vec`'s `rotate_left(usize)`).
    pub(in crate::codegen::rust) fn integer_method_declared_by_core_surface(&self, recv: Option<&crate::parser::Type>, method: &str) -> bool {
        recv.is_some_and(crate::codegen::rust::type_classification_utilities::is_integer_type) && self.core_surface().numeric_method(false, method).is_some()
    }

    /// Whether a call can take part in an iterator chain at all: the surface declares the method on an iterator or
    /// on a type that produces one. Asked before any receiver is inferred (inferring walks the whole call chain, once
    /// per link, which is exponential in a long builder chain).
    fn surface_declares_chain_method(&self, method: &str) -> bool {
        let surface = self.core_surface();
        [ITERATOR, COLLECTION, TEXT].iter().any(|t| surface.declared(t, method).is_some())
    }

    /// True when `receiver.method(|x| ..)` gets `.iter()` inserted (a list receiver, an iterator adapter).
    fn adapter_gets_inserted_iter(&self, object: &Expression<'ast>, method: &str, receiver: &Option<Type>, surface: &CoreSurface) -> bool {
        let iterates_by_reference = Self::is_collection_literal_expr(object) || receiver.as_ref().is_some_and(Self::type_is_iterable_collection);
        // `xs.into_iter().map(..)` / `xs.iter().map(..)`: the receiver already is an iterator, nothing is inserted
        let already_iterator = matches!(object, Expression::MethodCall { method: producer, .. }
            if surface.declared(COLLECTION, producer).and_then(|(_, _, _, ret)| ret).is_some_and(|ret| is_iterator(&ret)));
        iterates_by_reference && !already_iterator && Self::is_direct_iterator_adapter(method)
    }

    /// The declared iterator over a collection that the inserted borrowing iteration gives (`Iterator<&T>`).
    fn inserted_iterator_type(collection: &Type, surface: &CoreSurface) -> Option<Type> {
        surface.method_signature(collection, INSERTED_ITERATION, &[])?.ret.filter(|t| is_iterator(t) && is_closed(t))
    }

    /// The `Iterator<Item>` type an expression evaluates to, typed from the declarations call by call.
    fn iterator_type_of(&self, expr: &Expression<'ast>, surface: &CoreSurface) -> Option<Type> {
        let Expression::MethodCall { object, method, type_args, .. } = expr else { return None };
        if !self.surface_declares_chain_method(method) {
            return None;
        }
        let turbofish = type_args.clone().unwrap_or_default();
        let recv = match self.iterator_type_of(object, surface) {
            Some(it) => it,
            None => {
                let collection = self.infer_expression_type(object)?;
                if let Some(ret) = surface.method_signature(&collection, method, &turbofish).and_then(|s| s.ret) {
                    if is_iterator(&ret) {
                        return is_closed(&ret).then_some(ret);
                    }
                }
                if !self.adapter_gets_inserted_iter(object, method, &Some(collection.clone()), surface) {
                    return None;
                }
                Self::inserted_iterator_type(&collection, surface)?
            }
        };
        let ret = surface.method_signature(&recv, method, &turbofish)?.ret?;
        (is_iterator(&ret) && is_closed(&ret)).then_some(ret)
    }

    /// The declared parameter types of the closure passed as argument `arg_index` of `object.method(..)`, when the
    /// call is an iterator adapter whose item type is known.
    pub(super) fn adapter_closure_param_types(&self, object: &Expression<'ast>, method: &str, arg_index: usize, receiver: &Option<Type>) -> Option<Vec<Type>> {
        let surface = self.core_surface();
        surface.declared(ITERATOR, method)?;
        // A receiver the declarations type as an iterator (`s.chars()`, `v.iter()`) gets nothing inserted.
        let iterator = match self.iterator_type_of(object, surface) {
            Some(it) => it,
            None if self.adapter_gets_inserted_iter(object, method, receiver, surface) => {
                Self::inserted_iterator_type(receiver.as_ref()?, surface)?
            }
            None => return None,
        };
        let sig = surface.method_signature(&iterator, method, &[])?;
        match sig.params.get(arg_index)? {
            Type::FunctionPointer { params, .. } if params.iter().all(is_closed) => Some(params.clone()),
            _ => None,
        }
    }

    /// The closure parameters of argument `arg_index` of `object.method(..)`, read from the receiver method's own
    /// declaration. An iterator adapter is typed through its chain; a surface type that declares the method itself
    /// (`Option<T>::map(f: fn(T) -> U)`, `Result<T, E>::and_then`, `Vec<T>::retain(f: fn(&T) -> bool)`) gives the
    /// closure exactly what it declares, so `opt.map(f)` hands `f` an owned `T`. Only a receiver known to be an iterator
    /// chain whose item type cannot be resolved is `UnknownIteratorElement`.
    pub(in crate::codegen::rust) fn closure_params_by_declaration(
        &self,
        object: &Expression<'ast>,
        method: &str,
        arg_index: usize,
        receiver: &Option<Type>,
    ) -> ClosureElement {
        if let Some(tys) = self.adapter_closure_param_types(object, method, arg_index, receiver) {
            return ClosureElement::Declared(tys);
        }
        let surface = self.core_surface();
        if let Some(recv) = receiver.as_ref() {
            if let Some(name) = surface_type_name(recv) {
                if name != ITERATOR && surface.has(name, method) {
                    return match surface
                        .method_signature(recv, method, &[])
                        .and_then(|sig| sig.params.get(arg_index).cloned())
                    {
                        Some(Type::FunctionPointer { params, .. }) => {
                            ClosureElement::Declared(params)
                        }
                        _ => ClosureElement::Undeclared,
                    };
                }
            }
        }
        if self.receiver_is_iterator_chain(object, method, receiver, surface) {
            ClosureElement::UnknownIteratorElement
        } else {
            ClosureElement::Undeclared
        }
    }

    /// Whether `object.method(..)` is an iterator adapter call: `Iterator` itself declares `method`, and the receiver is a
    /// sequence (iterated through the inserted `.iter()`), an iterator, or the result of a declared iterator producer
    /// (`v.iter()`, `s.chars()`, `v.into_iter().filter(..)`).
    fn receiver_is_iterator_chain(
        &self,
        object: &Expression<'ast>,
        method: &str,
        receiver: &Option<Type>,
        surface: &CoreSurface,
    ) -> bool {
        if !surface.has(ITERATOR, method) {
            return false;
        }
        if receiver
            .as_ref()
            .and_then(surface_type_name)
            .is_some_and(is_element_container)
            || Self::is_collection_literal_expr(object)
        {
            return true;
        }
        matches!(object, Expression::MethodCall { method: producer, .. }
        if [ITERATOR, COLLECTION, TEXT].iter().any(|t| {
            surface.declared(t, producer).and_then(|(_, _, _, ret)| ret).is_some_and(|ret| is_iterator(&ret))
        }))
    }

    /// True when `receiver.method(|x| ..)` gets `.iter()` inserted and the adapter's declared closure takes the element only.
    pub(super) fn closure_receives_element_ref(&self, object: &Expression<'ast>, method: &str, receiver: &Option<Type>) -> bool {
        let surface = self.core_surface();
        if !self.adapter_gets_inserted_iter(object, method, receiver, surface) {
            return false;
        }
        surface.declared(ITERATOR, method).is_some_and(|(type_generics, _, params, _)| {
            matches!(params.as_slice(), [Type::FunctionPointer { params: closure, .. }]
                if matches!(closure.as_slice(), [Type::Custom(t) | Type::Generic(t)] if type_generics.first() == Some(t)))
        })
    }

    /// The closure's parameters take the declared types of the adapter's closure: record them (`x: &T`,
    /// `n: &&T`) so field reads have a type and operators dereference to the value.
    pub(super) fn bind_element_param_types(&mut self, object: &Expression<'ast>, method: &str, arg_index: usize, arg: &Expression<'ast>, receiver: &Option<Type>) -> BoundParams {
        let mut bound = BoundParams { types: Vec::new(), depths: Vec::new(), unknown: Vec::new() };
        let Expression::Closure { parameters, .. } = arg else { return bound };
        let Some(declared) = self.adapter_closure_param_types(object, method, arg_index, receiver) else {
            // An iterator adapter whose item type is unknown: its parameters are marked, so a fn-pointer call that
            // feeds one to an owned formal is reported instead of spelled by guess.
            let unknown_item =
                self.receiver_is_iterator_chain(object, method, receiver, self.core_surface());
            for p in parameters.iter() {
                let name = Self::closure_param_binding_name(p);
                let before = if unknown_item {
                    self.idiom
                        .unknown_adapter_element_params
                        .insert(name.clone(), method.to_string())
                } else {
                    // not an adapter's item: it shadows an outer parameter of the same name
                    self.idiom.unknown_adapter_element_params.remove(&name)
                };
                if unknown_item || before.is_some() {
                    bound.unknown.push((name, before));
                }
            }
            return bound;
        };
        if declared.len() != parameters.len() {
            return bound;
        }
        for (p, ty) in parameters.iter().zip(declared) {
            // A written element type (`|x: int|`) names the value; the declaration still decides how many references
            // the parameter is behind (`filter(|x: int| ..)` is `|x: &&i64|`).
            let name = Self::closure_param_binding_name(p);
            let (depth, _) = reference_depth(&ty);
            let before_depth = self.idiom.adapter_closure_param_depth.insert(name.clone(), depth);
            bound.depths.push((name.clone(), before_depth));
            // a declared element shadows an outer closure's parameter of the same name whose element was unknown
            if let Some(outer) = self.idiom.unknown_adapter_element_params.remove(&name) {
                bound.unknown.push((name.clone(), Some(outer)));
            }
            let before = self.local_var_types.insert(name.clone(), ty);
            bound.types.push((name, before));
        }
        bound
    }

    pub(super) fn release_element_param_types(&mut self, bound: BoundParams) {
        for (name, before) in bound.types.into_iter().rev() {
            match before {
                Some(t) => self.local_var_types.insert(name, t),
                None => self.local_var_types.remove(&name),
            };
        }
        for (name, before) in bound.depths.into_iter().rev() {
            match before {
                Some(d) => self.idiom.adapter_closure_param_depth.insert(name, d),
                None => self.idiom.adapter_closure_param_depth.remove(&name),
            };
        }
        for (name, before) in bound.unknown.into_iter().rev() {
            match before {
                Some(m) => self.idiom.unknown_adapter_element_params.insert(name, m),
                None => self.idiom.unknown_adapter_element_params.remove(&name),
            };
        }
    }
}
