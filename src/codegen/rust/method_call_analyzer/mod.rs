//! Method Call Analyzer — facts about a callee's formal parameters that argument generation asks for.

mod copy_detection;

use crate::parser::Type;

/// Reads a callee's signature for the conversions its arguments need
pub struct MethodCallAnalyzer;

impl MethodCallAnalyzer {
    /// True when codegen spells the callee's formal parameter `sig_param_idx` as `&str` in Rust
    pub fn callee_param_is_rust_str_slice(
        method_signature: &Option<crate::analyzer::FunctionSignature>,
        sig_param_idx: usize,
    ) -> bool {
        method_signature
            .as_ref()
            .and_then(|sig| sig.param_types.get(sig_param_idx))
            .is_some_and(|pt| {
                matches!(
                    pt,
                    Type::Reference(inner)
                        if crate::codegen::rust::types::is_windjammer_text_type(inner)
                            || matches!(&**inner, Type::Custom(s) if s == "str")
                )
            })
    }
}
