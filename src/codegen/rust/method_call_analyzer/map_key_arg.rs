//! Is the argument at `param_idx` the key of a std map lookup (so it is passed borrowed)?

use crate::analyzer::{FunctionSignature, SignatureRegistry};

/// A receiver `declared` says the program declares (`struct Map`) is never a std map: its first argument is an
/// ordinary argument, whatever the method is called.
pub(super) fn is_map_key_lookup_arg(
    method: &str,
    param_idx: usize,
    method_signature: &Option<FunctionSignature>,
    receiver_type_name: Option<&str>,
    signature_registry: Option<&SignatureRegistry>,
    declared: &dyn Fn(&str) -> bool,
) -> bool {
    if param_idx != 0 || receiver_type_name.is_some_and(declared) {
        return false;
    }
    if let Some(sig) = method_signature {
        if crate::codegen::rust::stdlib_method_traits::is_collection_key_lookup(
            sig,
            param_idx,
            receiver_type_name,
        ) {
            return true;
        }
    }
    signature_registry.is_some_and(|registry| {
        crate::codegen::rust::stdlib_method_traits::method_is_map_key_qualified(
            method,
            receiver_type_name,
            registry,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_arg(receiver: &str, declared: &dyn Fn(&str) -> bool) -> bool {
        is_map_key_lookup_arg(
            "get",
            0,
            &None,
            Some(receiver),
            Some(SignatureRegistry::stdlib()),
            declared,
        )
    }

    #[test]
    fn the_first_argument_of_a_std_map_lookup_is_its_key() {
        assert!(key_arg("HashMap", &|_| false));
        assert!(key_arg("Map", &|_| false));
    }

    #[test]
    fn a_declared_type_named_like_a_map_has_no_key_argument() {
        assert!(!key_arg("Map", &|t| t == "Map"));
        assert!(!key_arg("HashMap", &|t| t == "HashMap"));
        assert!(
            key_arg("HashMap", &|t| t == "Map"),
            "declaring `Map` leaves `HashMap` a map"
        );
    }
}
