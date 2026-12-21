//! IR-driven call-site argument coercion for Rust codegen.
//!
//! When `IrCutoverConfig.call_sites` is enabled, applies `encode_call_argument`
//! using callee signature expectations instead of heuristic borrow passes.
//!
//! One module per concern; every module adds methods to `CodeGenerator`.

mod auto_clone;
mod call_site_coercion;
mod collection_key_args;
mod cross_crate_and_text_peels;
mod forwarder_and_copy_aggregate;
mod ir_signature_expectations;
mod mut_borrow_reconcile;
mod numeric_formal_casts;
mod ownership_contract;
mod recursive_and_multipass_demotion;
mod registry_and_runtime_std_args;
mod reuse_clone;
mod safety_type_inference;
mod stale_borrow_peels;

#[cfg(test)]
mod ir_total_tests {
    use crate::parser::{Expression, Statement, Type};
    use crate::analyzer::{Analyzer, OwnershipMode};
    use crate::codegen::rust::{CodeGenerator, IrCutoverConfig};
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::CompilationTarget;

    #[test]
    fn apply_ir_returns_some_when_call_sites_on_for_known_callee() {
        let source = r#"
fn takes_borrowed(s: string) {}
fn main() {
    let x = "hi"
    takes_borrowed(x)
}
"#;
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize_with_locations();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().expect("parse");
        let mut analyzer = Analyzer::new();
        let (analyzed, mut registry, _) = analyzer.analyze_program(&program).expect("analyze");
        let _ = analyzed;
        // Ensure Borrowed formal is visible to IR.
        let sig = registry
            .signatures
            .get_mut("takes_borrowed")
            .expect("takes_borrowed signature from analyzer");
        sig.param_ownership = vec![OwnershipMode::Borrowed];
        sig.emitted_rust_ref_params = Some(vec![true]);

        let mut gen = CodeGenerator::new(registry.clone(), CompilationTarget::Rust);
        gen.ir_cutover = IrCutoverConfig {
            ownership: true,
            clones: true,
            param_types: true,
            str_ref: true,
            call_sites: true,
            locals: true,
        };

        let call_arg = program
            .items
            .iter()
            .find_map(|item| {
                if let crate::parser::Item::Function { decl, .. } = item {
                    if decl.name != "main" {
                        return None;
                    }
                    decl.body.iter().find_map(|stmt| {
                        if let crate::parser::Statement::Expression { expr, .. } = stmt {
                            if let Expression::Call { arguments, .. } = expr {
                                return arguments.first().map(|(_, a)| *a);
                            }
                        }
                        None
                    })
                } else {
                    None
                }
            })
            .expect("call arg");

        let coerced = gen.apply_ir_call_site_coercion(
            &registry,
            "takes_borrowed",
            0,
            call_arg,
            "x",
            registry.get_signature("takes_borrowed"),
            None,
            Some(1),
        );
        assert!(
            coerced.is_some(),
            "IR must always coerce known callees when call_sites is on"
        );
    }

    #[test]
    fn module_boundary_callee_detection() {
        assert!(CodeGenerator::is_module_boundary_callee(
            "unknown_crate::missing_api"
        ));
        assert!(CodeGenerator::is_module_boundary_callee(
            "wal::replay_to_lsn"
        ));
        assert!(!CodeGenerator::is_module_boundary_callee("HashMap::new"));
        assert!(!CodeGenerator::is_module_boundary_callee("Self::new"));
        assert!(!CodeGenerator::is_module_boundary_callee("plain_fn"));
        // Same-crate paths resolve via bare-name registry entries.
        assert!(!CodeGenerator::is_module_boundary_callee(
            "crate::circuit_row::copy_rows"
        ));
        assert!(!CodeGenerator::is_module_boundary_callee(
            "crate::vec_map::vec_map_get_f64"
        ));
    }

    #[test]
    fn demoted_str_formal_strips_stale_clone_before_borrow() {
        let source = r#"
fn takes_str(json: string) -> string { json }
fn dispatch(json: string) -> string {
    if takes_str(json) != "" { json } else { "" }
}
"#;
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize_with_locations();
        let mut parser = Parser::new(tokens);
        let program = parser.parse().expect("parse");
        let mut analyzer = Analyzer::new();
        let (_, mut registry, _) = analyzer.analyze_program(&program).expect("analyze");
        let sig = registry
            .signatures
            .get_mut("takes_str")
            .expect("takes_str signature");
        sig.param_ownership = vec![OwnershipMode::Borrowed];
        sig.emitted_rust_ref_params = Some(vec![true]);
        sig.param_types = vec![Type::Reference(Box::new(Type::Custom("str".into())))];

        let mut gen = CodeGenerator::new(registry.clone(), CompilationTarget::Rust);
        gen.ir_cutover = IrCutoverConfig {
            ownership: true,
            clones: true,
            param_types: true,
            str_ref: true,
            call_sites: true,
            locals: true,
        };
        gen.current_function_params = vec![crate::parser::Parameter {
            name: "json".into(),
            pattern: None,
            type_: Type::String,
            ownership: crate::parser::OwnershipHint::Inferred,
            is_mutable: false,
            decorators: vec![],
        }];
        gen.in_if_condition = true;

        let call_arg = program
            .items
            .iter()
            .find_map(|item| {
                if let crate::parser::Item::Function { decl, .. } = item {
                    if decl.name != "dispatch" {
                        return None;
                    }
                    decl.body.iter().find_map(|stmt| {
                        if let crate::parser::Statement::If { condition, .. } = stmt {
                            if let Expression::Binary { left, .. } = condition {
                                if let Expression::Call { arguments, .. } = &**left {
                                    return arguments.first().map(|(_, a)| *a);
                                }
                            }
                        }
                        None
                    })
                } else {
                    None
                }
            })
            .expect("call arg in if condition");

        let coerced = gen
            .apply_ir_call_site_coercion(
                &registry,
                "takes_str",
                0,
                call_arg,
                "json.clone()",
                registry.get_signature("takes_str"),
                None,
                Some(1),
            )
            .expect("IR coercion");
        assert!(
            !coerced.contains(".clone()"),
            "demoted &str formal must not keep stale clone, got: {coerced}"
        );
        assert!(
            coerced.starts_with('&'),
            "demoted &str formal must borrow owned caller param, got: {coerced}"
        );
    }
}
