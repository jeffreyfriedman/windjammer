//! Copy-ness classification (`is_copy_type`) for ownership inference.

use crate::parser::Type;

use super::Analyzer;

impl<'ast> Analyzer<'ast> {
    #[allow(clippy::only_used_in_recursion)]
    pub(crate) fn is_copy_type(&self, ty: &Type) -> bool {
        match ty {
            Type::Int | Type::Int32 | Type::Uint | Type::Float | Type::Bool => true,
            Type::Reference(_) => true,
            Type::MutableReference(_) => false,
            Type::Tuple(types) => types.iter().all(|t| self.is_copy_type(t)),
            Type::Option(inner) => self.is_copy_type(inner),
            Type::Result(ok_type, err_type) => {
                self.is_copy_type(ok_type) && self.is_copy_type(err_type)
            }
            Type::Array(inner, _size) => self.is_copy_type(inner),
            Type::Vec(_) => false,
            Type::FunctionPointer { .. } => true,
            Type::RawPointer { .. } => true,
            Type::Custom(name) => {
                if self.copy_enums.contains(name) {
                    return true;
                }
                if self.copy_structs.contains(name) {
                    return true;
                }
                if name
                    .split("::")
                    .last()
                    .is_some_and(|base| self.copy_structs.contains(base))
                {
                    return true;
                }
                // A struct the program declares is what its declaration says; the name is a hint only for one it doesn't.
                match self.lookup_struct_fields_for_type(name) {
                    Some(fields) if !fields.is_empty() => fields.values().all(|t| self.is_copy_type(t)),
                    _ => crate::type_classification::is_copy_primitive(name) || crate::type_classification::is_known_copy_aggregate(name),
                }
            }
            _ => false,
        }
    }

    /// `Vec<T>` / `[T; N]` / `Parameterized(Vec, …)` whose element type is Copy.
    /// For-in over these can share-borrow the collection (P3.528).
    pub(crate) fn collection_of_copy_elements(&self, ty: &Type) -> bool {
        match ty {
            Type::Vec(inner) | Type::Array(inner, _) => self.is_copy_type(inner),
            Type::Parameterized(name, args)
                if (name == "Vec" || name.ends_with("::Vec")) && !args.is_empty() =>
            {
                self.is_copy_type(&args[0])
            }
            Type::Reference(inner) | Type::MutableReference(inner) => {
                self.collection_of_copy_elements(inner)
            }
            _ => false,
        }
    }
}
