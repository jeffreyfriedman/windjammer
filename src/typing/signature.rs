//! What a call takes and gives.

use super::value_type::ValueType;

/// The declared signature of a function or method; its type parameters are `ValueType::Param`.
#[derive(Debug, Clone)]
pub struct Signature {
    pub generics: Vec<String>,
    /// The value it is called on, for a method.
    pub receiver: Option<ValueType>,
    pub params: Vec<ValueType>,
    pub result: ValueType,
}
