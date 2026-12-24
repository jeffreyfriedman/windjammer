//! Copy-type detection for parameter annotations.

use crate::parser::Type;

use super::MethodCallAnalyzer;

impl MethodCallAnalyzer {
    /// Is a value of this annotated type Copy in the generated Rust?
    pub fn is_copy_type_annotation_pub(type_: &Type) -> bool {
        match type_ {
            Type::Int | Type::Int32 | Type::Uint | Type::Float | Type::Bool => true,
            Type::Custom(name) => {
                crate::type_classification::is_copy_primitive(name) || name == "int"
            }
            Type::Reference(_) | Type::MutableReference(_) => true,
            Type::RawPointer { .. } | Type::FunctionPointer { .. } => true,
            Type::Tuple(types) => types.iter().all(Self::is_copy_type_annotation_pub),
            _ => false,
        }
    }
}
