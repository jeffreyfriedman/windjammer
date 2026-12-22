use super::*;
use crate::analyzer::{FunctionSignature, OwnershipMode};
use crate::parser::Type;

#[test]
fn pick_prefers_mut_borrowed_over_ast_owned_custom_stub() {
    // Post-formal-refresh live `&mut T` (MutableReference). Pre-wrap bare
    // MutBorrowed + emitted=false is indistinguishable from stale importer
    // MutBorrowed that P3.619 must lose to path-dep Owned.
    let mut_borrowed = FunctionSignature {
        name: "apply_rotation".into(),
        param_types: vec![Type::MutableReference(Box::new(Type::Custom(
            "Transform".into(),
        )))],
        formal_param_types: vec![Type::Custom("Transform".into())],
        param_ownership: vec![OwnershipMode::MutBorrowed],
        return_type: None,
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    let ast_owned = FunctionSignature {
        name: "apply_rotation".into(),
        param_types: vec![Type::Custom("Transform".into())],
        formal_param_types: vec![Type::Custom("Transform".into())],
        param_ownership: vec![OwnershipMode::Owned],
        return_type: None,
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    let picked = pick_codegen_refreshed_signature([Some(mut_borrowed.clone()), Some(ast_owned)])
        .expect("pick");
    assert_eq!(
        picked.param_ownership.first().copied(),
        Some(OwnershipMode::MutBorrowed),
        "live MutBorrowed (&mut T) must beat AST Owned Custom stub"
    );
}

#[test]
fn pick_path_dep_owned_custom_beats_stale_mut_borrowed_without_mut_ref() {
    // P3.619: wj_cron::matches_cron package meta (Owned + emitted=false) must
    // beat importer/analyzer MutBorrowed on bare CronExpr (no MutableReference).
    let package_owned = FunctionSignature {
        name: "matches_cron".into(),
        param_types: vec![Type::Custom("CronExpr".into()), Type::Int],
        formal_param_types: vec![Type::Custom("CronExpr".into()), Type::Int],
        param_ownership: vec![OwnershipMode::Owned, OwnershipMode::Owned],
        return_type: Some(Type::Bool),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![false, false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    let stale_mut = FunctionSignature {
        name: "matches_cron".into(),
        param_types: vec![Type::Custom("CronExpr".into()), Type::Int],
        formal_param_types: vec![Type::Custom("CronExpr".into()), Type::Int],
        param_ownership: vec![OwnershipMode::MutBorrowed, OwnershipMode::Owned],
        return_type: Some(Type::Bool),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![false, false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    let picked = pick_codegen_refreshed_signature([Some(stale_mut), Some(package_owned.clone())])
        .expect("pick");
    assert_eq!(
        picked.param_ownership.first().copied(),
        Some(OwnershipMode::Owned),
        "path-dep Owned CronExpr must beat stale MutBorrowed (no MutableReference)"
    );
}

#[test]
fn pick_mut_self_codegen_owned_string_beats_analysis_only_borrowed_leaf() {
    // Analysis-only Logger::info (passthrough demote) arrives first with MutBorrowed
    // self + Borrowed message. Codegen refresh has Owned String + emit flags.
    let analysis_only = FunctionSignature {
        name: "info".into(),
        param_types: vec![
            Type::MutableReference(Box::new(Type::Custom("Self".into()))),
            Type::Reference(Box::new(Type::Custom("str".into()))),
        ],
        formal_param_types: vec![Type::String],
        param_ownership: vec![OwnershipMode::MutBorrowed, OwnershipMode::Borrowed],
        return_type: None,
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: true,
        is_extern: false,
        emitted_rust_ref_params: None,
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    let codegen_refresh = FunctionSignature {
        name: "Logger::info".into(),
        param_types: vec![
            Type::MutableReference(Box::new(Type::Custom("Self".into()))),
            Type::String,
        ],
        formal_param_types: vec![Type::String],
        param_ownership: vec![OwnershipMode::MutBorrowed, OwnershipMode::Owned],
        return_type: None,
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: true,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![false, false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    let picked =
        pick_codegen_refreshed_signature([Some(analysis_only), Some(codegen_refresh.clone())])
            .expect("pick");
    assert_eq!(
        picked.emitted_rust_ref_params.as_deref(),
        Some(&[false, false][..]),
        "codegen-refreshed Owned String must beat analysis-only Borrowed leaf"
    );
    assert_eq!(
        picked.param_ownership.get(1).copied(),
        Some(OwnershipMode::Owned)
    );
    assert!(matches!(picked.param_types.get(1), Some(Type::String)));
}

#[test]
fn pick_prefers_mixed_owned_string_over_all_ref_importer_stub() {
    let mixed = FunctionSignature {
        name: "require_nonempty".into(),
        param_types: vec![
            Type::Reference(Box::new(Type::Custom("str".into()))),
            Type::String,
        ],
        formal_param_types: vec![
            Type::Reference(Box::new(Type::Custom("str".into()))),
            Type::String,
        ],
        param_ownership: vec![OwnershipMode::Borrowed, OwnershipMode::Owned],
        return_type: Some(Type::Result(Box::new(Type::String), Box::new(Type::String))),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![true, false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    let all_ref_stub = FunctionSignature {
        name: "require_nonempty".into(),
        param_types: vec![Type::String, Type::String],
        formal_param_types: vec![Type::String, Type::String],
        param_ownership: vec![OwnershipMode::Borrowed, OwnershipMode::Borrowed],
        return_type: Some(Type::Result(Box::new(Type::String), Box::new(Type::String))),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![true, true]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    let stub_first =
        pick_codegen_refreshed_signature([Some(all_ref_stub.clone()), Some(mixed.clone())])
            .expect("pick stub-first");
    assert_eq!(
        stub_first.param_ownership,
        vec![OwnershipMode::Borrowed, OwnershipMode::Owned],
        "defining mixed formals must beat importer all-ref stub"
    );
    let mixed_first =
        pick_codegen_refreshed_signature([Some(mixed), Some(all_ref_stub.clone())]).expect("pick");
    assert_eq!(
        mixed_first.param_ownership,
        vec![OwnershipMode::Borrowed, OwnershipMode::Owned]
    );
    let kept = prefer_shared_text_ref_signature(Some(mixed_first.clone()), Some(&all_ref_stub), 1)
        .expect("prefer");
    assert_eq!(
        kept.param_ownership,
        vec![OwnershipMode::Borrowed, OwnershipMode::Owned],
        "prefer_shared must not undo mixed owned value with importer all-ref stub"
    );
}

fn mixed_require_nonempty() -> FunctionSignature {
    FunctionSignature {
        name: "require_nonempty".into(),
        param_types: vec![
            Type::Reference(Box::new(Type::Custom("str".into()))),
            Type::String,
        ],
        formal_param_types: vec![
            Type::Reference(Box::new(Type::Custom("str".into()))),
            Type::String,
        ],
        param_ownership: vec![OwnershipMode::Borrowed, OwnershipMode::Owned],
        return_type: Some(Type::Result(Box::new(Type::String), Box::new(Type::String))),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![true, false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    }
}

fn all_ref_require_nonempty_stub() -> FunctionSignature {
    FunctionSignature {
        name: "require_nonempty".into(),
        param_types: vec![
            Type::Reference(Box::new(Type::Custom("str".into()))),
            Type::Reference(Box::new(Type::Custom("str".into()))),
        ],
        formal_param_types: vec![Type::String, Type::String],
        param_ownership: vec![OwnershipMode::Borrowed, OwnershipMode::Borrowed],
        return_type: Some(Type::Result(Box::new(Type::String), Box::new(Type::String))),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![true, true]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    }
}

#[test]
fn merge_refresh_keeps_mixed_owned_over_importer_all_ref_stub() {
    let mut mixed = mixed_require_nonempty();
    merge_codegen_refresh_metadata(&mut mixed, &all_ref_require_nonempty_stub());
    assert_eq!(
        mixed.emitted_rust_ref_params.as_deref(),
        Some(&[true, false][..]),
        "OR-union of emit flags must not turn owned value into shared-ref"
    );
    assert_eq!(
        mixed.param_ownership,
        vec![OwnershipMode::Borrowed, OwnershipMode::Owned]
    );
}

#[test]
fn merge_refresh_upgrades_importer_stub_to_defining_mixed() {
    let mut stub = all_ref_require_nonempty_stub();
    merge_codegen_refresh_metadata(&mut stub, &mixed_require_nonempty());
    assert_eq!(
        stub.emitted_rust_ref_params.as_deref(),
        Some(&[true, false][..]),
        "defining mixed must replace importer all-ref, not OR-union to [true, true]"
    );
    assert_eq!(
        stub.param_ownership,
        vec![OwnershipMode::Borrowed, OwnershipMode::Owned]
    );
}

#[test]
fn merge_refresh_must_not_undo_trait_owned_string_password() {
    let mut registry = SignatureRegistry::empty();
    registry.record_trait_method_key("CredentialAuthenticator::authenticate".into());
    registry.add_function(
        "CredentialAuthenticator::authenticate".into(),
        FunctionSignature {
            name: "authenticate".into(),
            param_types: vec![Type::Custom("Self".into()), Type::String, Type::String],
            formal_param_types: vec![Type::Custom("Self".into()), Type::String, Type::String],
            param_ownership: vec![
                OwnershipMode::Borrowed,
                OwnershipMode::Owned,
                OwnershipMode::Owned,
            ],
            return_type: None,
            return_ownership: OwnershipMode::Owned,
            has_self_receiver: true,
            is_extern: false,
            emitted_rust_ref_params: Some(vec![false, false, false]),
            string_ref_string_formal_params: None,
            field_extract_params: None,
            forwarding_borrow_params: None,
        },
    );
    let impl_refresh = FunctionSignature {
        name: "SeedCredentialAuthenticator::authenticate".into(),
        param_types: vec![
            Type::Custom("Self".into()),
            Type::String,
            Type::Reference(Box::new(Type::Custom("str".into()))),
        ],
        formal_param_types: vec![Type::Custom("Self".into()), Type::String, Type::String],
        param_ownership: vec![
            OwnershipMode::Borrowed,
            OwnershipMode::Owned,
            OwnershipMode::Borrowed,
        ],
        return_type: None,
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: true,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![false, false, true]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    registry.add_function(
        "SeedCredentialAuthenticator::authenticate".into(),
        impl_refresh.clone(),
    );
    let mut into = impl_refresh;
    merge_registry_codegen_refresh_if_present(
        &mut into,
        &registry,
        &["SeedCredentialAuthenticator::authenticate".into()],
    );
    assert_eq!(
        into.param_ownership.get(2),
        Some(&OwnershipMode::Owned),
        "trait owned string must beat impl shared-ref refresh on password"
    );
    assert_eq!(into.param_types.get(2), Some(&Type::String));
}

#[test]
fn registry_refresh_prefers_mixed_over_more_true_flags() {
    let mut local = SignatureRegistry::empty();
    local.add_function("require_nonempty".into(), all_ref_require_nonempty_stub());
    local.add_function(
        "validate_pkg::require_nonempty".into(),
        mixed_require_nonempty(),
    );
    let mut into = mixed_require_nonempty();
    merge_registry_codegen_refresh_if_present(
        &mut into,
        &local,
        &[
            "require_nonempty".into(),
            "validate_pkg::require_nonempty".into(),
        ],
    );
    assert_eq!(
        into.emitted_rust_ref_params.as_deref(),
        Some(&[true, false][..]),
        "pick_stronger must not prefer importer [true, true] over mixed [true, false]"
    );
    assert_eq!(
        into.param_ownership,
        vec![OwnershipMode::Borrowed, OwnershipMode::Owned]
    );
}

#[test]
fn import_alias_owned_get_must_not_merge_foreign_query_get_refresh() {
    let owned_get = FunctionSignature {
        name: "owned_pkg::get".into(),
        param_types: vec![Type::String, Type::String],
        formal_param_types: vec![Type::String, Type::String],
        param_ownership: vec![OwnershipMode::Owned, OwnershipMode::Owned],
        return_type: Some(Type::Option(Box::new(Type::String))),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![false, false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    let borrowed_query_get = FunctionSignature {
        name: "query_get".into(),
        param_types: vec![
            Type::Reference(Box::new(Type::Custom("str".into()))),
            Type::Reference(Box::new(Type::Custom("str".into()))),
        ],
        formal_param_types: vec![Type::String, Type::String],
        param_ownership: vec![OwnershipMode::Borrowed, OwnershipMode::Borrowed],
        return_type: Some(Type::Option(Box::new(Type::String))),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![true, true]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    let mut merged = owned_get.clone();
    merge_codegen_refresh_metadata(&mut merged, &borrowed_query_get);
    assert_eq!(
        merged.emitted_rust_ref_params.as_deref(),
        Some(&[false, false][..]),
        "foreign query_get must not OR-union shared-ref onto owned_pkg::get"
    );
    assert_eq!(
        merged.param_ownership,
        vec![OwnershipMode::Owned, OwnershipMode::Owned]
    );

    let picked = pick_codegen_refreshed_signature([
        Some(owned_get.clone()),
        Some(borrowed_query_get.clone()),
    ])
    .expect("pick");
    assert_eq!(
        sig_simple_name(&picked.name),
        "get",
        "first-shared-ref must not steal a different simple name"
    );
    assert_eq!(
        picked.emitted_rust_ref_params.as_deref(),
        Some(&[false, false][..])
    );

    let preferred =
        prefer_shared_ref_signature(Some(owned_get), Some(&borrowed_query_get), 0).unwrap();
    assert_eq!(sig_simple_name(&preferred.name), "get");
    assert_eq!(
        preferred.emitted_rust_ref_params.as_deref(),
        Some(&[false, false][..])
    );

    let mut local = SignatureRegistry::empty();
    local.add_function("owned_pkg::get".into(), merged.clone());
    local.add_function("query_get".into(), borrowed_query_get);
    let mut into = merged;
    merge_registry_codegen_refresh_if_present(
        &mut into,
        &local,
        &["query_get".into(), "owned_pkg::get".into()],
    );
    assert_eq!(
        into.emitted_rust_ref_params.as_deref(),
        Some(&[false, false][..]),
        "registry suffix/key query_get must not refresh owned_pkg::get"
    );
}

#[test]
fn mut_borrowed_bare_vec_is_not_owned_emission() {
    let sig = FunctionSignature {
        name: "CsgScene::emit_node_instructions".into(),
        param_types: vec![
            Type::Custom("CsgScene".into()),
            Type::Int32,
            Type::Vec(Box::new(Type::Float)),
        ],
        formal_param_types: vec![
            Type::Custom("CsgScene".into()),
            Type::Int32,
            Type::Vec(Box::new(Type::Float)),
        ],
        param_ownership: vec![
            OwnershipMode::Borrowed,
            OwnershipMode::Owned,
            OwnershipMode::MutBorrowed,
        ],
        return_type: None,
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: true,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![false, false, false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    assert!(
        !emitted_owned_arg_contract(&sig, 2),
        "demoted &mut Vec must not count as owned emission"
    );
}
