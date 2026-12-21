//! Format Windjammer [`Type`] values for IDE/MCP output.
//!
//! The formatter is defined once, in the parser layer (`parser::type_format`), which this module re-exports.

pub use crate::parser::type_format::format_wj_type;

#[cfg(test)]
mod tests {
    use super::format_wj_type;
    use crate::parser::ast::types::Type;

    #[test]
    fn closure_trait_types_render_with_dyn_or_impl() {
        let dyn_fn = Type::ClosureTrait {
            kind: "Fn".to_string(),
            params: vec![Type::Int],
            return_type: Some(Box::new(Type::Int)),
            dynamic: true,
        };
        assert_eq!(format_wj_type(&dyn_fn), "dyn Fn(int) -> int");

        let impl_fn_mut = Type::ClosureTrait {
            kind: "FnMut".to_string(),
            params: vec![Type::String],
            return_type: None,
            dynamic: false,
        };
        assert_eq!(format_wj_type(&impl_fn_mut), "impl FnMut(string)");
    }

    #[test]
    fn int32_renders_as_i32() {
        assert_eq!(format_wj_type(&Type::Int32), "i32");
    }
}
