//! What a call takes and gives: a declared signature, and one use of it.

use super::type_parameters::{open, Bindings};
use super::value_type::{opaque, ValueType, Why};

/// The declared signature of a function or method; its type parameters are `ValueType::Param`.
#[derive(Debug, Clone)]
pub struct Signature {
    pub generics: Vec<String>,
    /// The value it is called on, for a method.
    pub receiver: Option<ValueType>,
    pub params: Vec<ValueType>,
    pub result: ValueType,
}

impl Signature {
    /// Of a value that holds a function.
    pub(super) fn of_value(params: Vec<ValueType>, result: ValueType) -> Signature {
        Signature {
            generics: Vec::new(),
            receiver: None,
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

/// One call of a signature. Nothing says yet what the signature's own type parameters stand for in it: they are open.
pub(super) struct Call {
    signature: Signature,
    bound: Bindings,
}

impl Call {
    pub(super) fn new(signature: Signature) -> Call {
        let bound = open(&signature.generics);
        Call { signature, bound }
    }

    /// The type wanted of argument `i`, as far as it is known.
    pub(super) fn wants(&self, i: usize) -> ValueType {
        let slot = self.signature.params.get(i).cloned();
        slot.unwrap_or(opaque(Why::Undeclared))
            .substitute(&self.bound)
    }

    /// The type of the call.
    pub(super) fn result(&self) -> ValueType {
        self.signature.result.substitute(&self.bound)
    }
}
