//! `self.field.get(..)` whose receiver is a std map: the lookup yields a shared reference into the field.

use super::self_analysis::{is_self_field_chain, resolve_self_field_chain_type_name};
use crate::analyzer::SignatureRegistry;
use crate::parser::{Expression, Type};
use std::collections::HashMap;

/// Check if an expression is `self.field.<map-key-get>(...)` (signature-driven, not name-only).
/// `declared` says whether a receiver type name is a type the program declares: such a type is never the std map.
pub fn is_self_field_get_call(
    expr: &Expression,
    registry: &SignatureRegistry,
    struct_name: Option<&str>,
    field_types: Option<&HashMap<String, HashMap<String, Type>>>,
    declared: &dyn Fn(&str) -> bool,
) -> bool {
    let Expression::MethodCall { object, method, .. } = expr else {
        return false;
    };
    if !is_self_field_chain(object) {
        return false;
    }
    let (Some(struct_name), Some(all_fields)) = (struct_name, field_types) else {
        return false;
    };
    let Some(receiver_type_name) =
        resolve_self_field_chain_type_name(object, struct_name, all_fields)
    else {
        return false;
    };
    !declared(&receiver_type_name)
        && crate::codegen::rust::stdlib_method_traits::is_map_shared_get_call(
            method,
            Some(&receiver_type_name),
            registry,
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_utils::test_alloc_expr;

    fn self_field_get(field: &str) -> &'static Expression<'static> {
        let this = test_alloc_expr(Expression::Identifier {
            name: "self".to_string(),
            location: None,
        });
        let place = test_alloc_expr(Expression::FieldAccess {
            object: this,
            field: field.to_string(),
            location: None,
        });
        let key = test_alloc_expr(Expression::Identifier {
            name: "k".to_string(),
            location: None,
        });
        test_alloc_expr(Expression::MethodCall {
            object: place,
            method: "get".to_string(),
            type_args: None,
            arguments: vec![(None, key)],
            location: None,
        })
    }

    fn holder_fields(field_type: &str) -> HashMap<String, HashMap<String, Type>> {
        HashMap::from([(
            "Holder".to_string(),
            HashMap::from([("m".to_string(), Type::Custom(field_type.to_string()))]),
        )])
    }

    fn is_get(field_type: &str, declared: &dyn Fn(&str) -> bool) -> bool {
        is_self_field_get_call(
            self_field_get("m"),
            SignatureRegistry::stdlib(),
            Some("Holder"),
            Some(&holder_fields(field_type)),
            declared,
        )
    }

    #[test]
    fn a_std_map_field_get_is_a_shared_get() {
        assert!(is_get("HashMap", &|_| false));
        assert!(is_get("Map", &|_| false), "the std `Map` is a map");
    }

    #[test]
    fn a_field_of_a_declared_type_named_like_a_map_is_not() {
        assert!(
            !is_get("Map", &|t| t == "Map"),
            "a declared `Map` is the user's type"
        );
        assert!(
            is_get("HashMap", &|t| t == "Map"),
            "declaring `Map` leaves `HashMap` a map"
        );
    }
}
