//! What a call takes and gives: a declared signature, and one use of it, whose type parameters the receiver, the
//! arguments and the wanted result fix.

use super::type_parameters::{open, Bindings};
use super::value_type::{opaque, ValueType, Why};

/// The declared signature of a function or method; its type parameters are `ValueType::Param`.
#[derive(Debug, Clone)]
pub struct Signature {
    pub generics: Vec<String>,
    /// The value it is called on, for a method.
    pub receiver: Option<ValueType>,
    /// The type parameters of the receiver's type, in the order it declares them, where `receiver` does not say.
    pub receiver_params: Vec<String>,
    pub params: Vec<ValueType>,
    pub result: ValueType,
}

impl Signature {
    /// Of a value that holds a function.
    pub(super) fn of_value(params: Vec<ValueType>, result: ValueType) -> Signature {
        Signature {
            generics: Vec::new(),
            receiver: None,
            receiver_params: Vec::new(),
            params,
            result,
        }
    }

    /// Of a call that writes the receiver as its first argument (`Type::method(value, ..)`).
    pub(super) fn receiver_first(mut self) -> Signature {
        self.params.splice(0..0, self.receiver.take());
        self
    }
}

/// One call of a signature.
pub(super) struct Call {
    signature: Signature,
    bound: Bindings,
}

impl Call {
    /// `given` are the type arguments the call writes (`collect::<Vec<int>>()`); they are the method's own, which come
    /// after those of its type.
    pub(super) fn new(signature: Signature, given: Vec<ValueType>) -> Call {
        let mut bound = open(&signature.generics);
        let own = signature.generics.len().saturating_sub(given.len());
        bound.extend(signature.generics[own..].iter().cloned().zip(given));
        Call { signature, bound }
    }

    /// The value it is called on has type `ty`.
    pub(super) fn on(&mut self, ty: &ValueType) {
        if let Some(r) = &self.signature.receiver {
            r.bind(ty, &mut self.bound);
        }
    }

    /// The result is wanted at type `ty`, which the arguments may only complete (a struct literal's fields).
    pub(super) fn expect(&mut self, ty: &ValueType) {
        self.signature.result.bind(ty, &mut self.bound);
    }

    /// The type wanted of argument `i`, as far as it is known.
    pub(super) fn wants(&self, i: usize) -> ValueType {
        self.slot(i).substitute(&self.bound)
    }

    /// Argument `i` has type `ty`.
    pub(super) fn learn(&mut self, i: usize, ty: &ValueType) {
        self.slot(i).bind(ty, &mut self.bound);
    }

    fn slot(&self, i: usize) -> ValueType {
        self.signature
            .params
            .get(i)
            .cloned()
            .unwrap_or(opaque(Why::Undeclared))
    }

    /// The type of the call.
    pub(super) fn result(&mut self, want: Option<&ValueType>) -> ValueType {
        let result = &self.signature.result;
        if let Some(w) = want {
            // `let xs: Vec<int> = "..".collect()`: only the wanted type fixes a parameter no argument has.
            if result.substitute(&self.bound).opaque() == Some(Why::Unfixed) {
                result.bind(w, &mut self.bound);
            }
        }
        result.substitute(&self.bound)
    }

    /// The receiver's type, with what the arguments said about it.
    pub(super) fn receiver(&self) -> Option<ValueType> {
        let r = self.signature.receiver.as_ref()?;
        Some(r.substitute(&self.bound))
    }

    /// What the receiver's own type parameters stand for now, in the order its type declares them.
    pub(super) fn receiver_parts(&self) -> Vec<ValueType> {
        self.signature
            .receiver_params
            .iter()
            .map(|n| ValueType::Param(n.clone()).substitute(&self.bound))
            .collect()
    }
}
