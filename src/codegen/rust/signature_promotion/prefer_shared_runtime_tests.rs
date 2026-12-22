use super::refresh_ranking::owned_emission_slot_count;
use super::*;
use crate::analyzer::{FunctionSignature, OwnershipMode};
use crate::parser::Type;
use std::collections::HashMap;

fn wj_owned_join() -> FunctionSignature {
    FunctionSignature {
        name: "strings::join".into(),
        param_types: vec![Type::Vec(Box::new(Type::String)), Type::String],
        formal_param_types: vec![Type::Vec(Box::new(Type::String)), Type::String],
        param_ownership: vec![OwnershipMode::Borrowed, OwnershipMode::Owned],
        return_type: Some(Type::String),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![true, false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    }
}

fn runtime_join() -> FunctionSignature {
    FunctionSignature {
        name: "strings::join".into(),
        param_types: vec![
            Type::Reference(Box::new(Type::Vec(Box::new(Type::String)))),
            Type::Reference(Box::new(Type::Custom("str".into()))),
        ],
        formal_param_types: vec![],
        param_ownership: vec![OwnershipMode::Borrowed, OwnershipMode::Borrowed],
        return_type: Some(Type::String),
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
fn prefer_shared_ref_picks_runtime_connection_query_over_wj_owned_sql() {
    let wj = FunctionSignature {
        name: "Connection::query".into(),
        param_types: vec![
            Type::Custom("Self".into()),
            Type::String,
            Type::Vec(Box::new(Type::String)),
        ],
        formal_param_types: vec![
            Type::Custom("Self".into()),
            Type::String,
            Type::Vec(Box::new(Type::String)),
        ],
        param_ownership: vec![
            OwnershipMode::Borrowed,
            OwnershipMode::Owned,
            OwnershipMode::Owned,
        ],
        return_type: None,
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: true,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![true, false, false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    let stdlib = crate::analyzer::SignatureRegistry::stdlib();
    let runtime = stdlib
        .get_signature("Connection::query")
        .expect("runtime Connection::query must be scanned into stdlib fallback");
    let sql_idx = wj.arg_param_index(0);
    let merged =
        prefer_shared_ref_signature(Some(wj), Some(runtime), sql_idx).expect("prefer_shared");
    assert!(
        crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&merged, sql_idx),
        "runtime AsRef/&str must win over WJ owned sql; got {:?}",
        merged.param_types.get(sql_idx)
    );
    assert!(
        merged
            .param_types
            .get(sql_idx)
            .is_some_and(crate::codegen::rust::string_utilities::param_is_rust_str_ref),
        "sql slot must be Reference(str), got {:?}",
        merged.param_types.get(sql_idx)
    );
}

#[test]
fn pick_prefers_user_join_without_emitted_flags_over_strings_join() {
    let user = FunctionSignature {
        name: "join".into(),
        param_types: vec![Type::String, Type::String],
        formal_param_types: vec![Type::String, Type::String],
        param_ownership: vec![OwnershipMode::Owned, OwnershipMode::Owned],
        return_type: Some(Type::Result(Box::new(Type::String), Box::new(Type::String))),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: None,
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    let std = runtime_join();
    let picked = pick_codegen_refreshed_signature([Some(std), Some(user)]).expect("pick");
    assert_eq!(
        picked.name, "join",
        "first-shared-ref must not keep strings::join over user join, got {}",
        picked.name
    );
}

#[test]
fn two_string_join_shape_is_not_strings_join_vec() {
    let user = FunctionSignature {
        name: "join".into(),
        param_types: vec![Type::String, Type::String],
        formal_param_types: vec![Type::String, Type::String],
        param_ownership: vec![OwnershipMode::Owned, OwnershipMode::Owned],
        return_type: Some(Type::String),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![true, false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    let std = runtime_join();
    assert!(
        !signature_param_shapes_compatible(&user, &std),
        "user join(string, string) must not match strings::join(Vec, str)"
    );
    assert!(owned_user_refresh_beats_stdlib_shared_ref(&user, &std));
    let mut infected = user.clone();
    merge_codegen_refresh_metadata(&mut infected, &std);
    assert!(
        infected.emitted_rust_ref_params.is_none()
            || infected.emitted_rust_ref_params.as_deref() == Some(&[true, false][..]),
        "strings::join must not OR-union [true, true] onto user join, got {:?}",
        infected.emitted_rust_ref_params
    );
    assert!(
        matches!(infected.param_ownership.get(1), Some(OwnershipMode::Owned)),
        "relative slot must stay Owned after refused merge, got {:?}",
        infected.param_ownership
    );
}

#[test]
fn prefer_shared_ref_keeps_local_user_join_over_strings_join() {
    let local = FunctionSignature {
        name: "join".into(),
        param_types: vec![Type::String, Type::String],
        formal_param_types: vec![Type::String, Type::String],
        param_ownership: vec![OwnershipMode::Owned, OwnershipMode::Owned],
        return_type: Some(Type::Result(Box::new(Type::String), Box::new(Type::String))),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![false, false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    let std = runtime_join();
    let merged = prefer_shared_ref_signature(Some(local), Some(&std), 0).unwrap();
    assert_eq!(
        merged.name, "join",
        "bare user join must not inherit strings::join; got {}",
        merged.name
    );
    assert_eq!(
        merged.emitted_rust_ref_params.as_deref(),
        Some(&[false, false][..])
    );
}

fn aging_sig(
    name: &str,
    param_types: Vec<Type>,
    ownership: Vec<OwnershipMode>,
    emitted: Vec<bool>,
) -> FunctionSignature {
    FunctionSignature {
        name: name.into(),
        param_types: param_types.clone(),
        formal_param_types: param_types,
        param_ownership: ownership,
        return_type: Some(Type::String),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(emitted),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    }
}

#[test]
fn text_demotion_emit_beats_snapshot_that_owns_more_strings() {
    let str_ref = Type::Reference(Box::new(Type::Custom("str".into())));
    let emit = aging_sig(
        "aging",
        vec![
            Type::Vec(Box::new(Type::Custom("Bucket".into()))),
            Type::Vec(Box::new(Type::Custom("Line".into()))),
            str_ref.clone(),
            str_ref.clone(),
            str_ref,
        ],
        vec![
            OwnershipMode::Owned,
            OwnershipMode::Owned,
            OwnershipMode::Borrowed,
            OwnershipMode::Borrowed,
            OwnershipMode::Borrowed,
        ],
        vec![false, false, true, true, true],
    );
    let snapshot = aging_sig(
        "aging",
        vec![
            Type::Vec(Box::new(Type::Custom("Bucket".into()))),
            Type::Reference(Box::new(Type::Vec(Box::new(Type::Custom("Line".into()))))),
            Type::String,
            Type::String,
            Type::String,
        ],
        vec![
            OwnershipMode::Owned,
            OwnershipMode::Borrowed,
            OwnershipMode::Owned,
            OwnershipMode::Owned,
            OwnershipMode::Owned,
        ],
        vec![false, true, false, false, false],
    );
    assert!(defining_text_demotion_beats_owned_string_snapshot(
        &emit, &snapshot
    ));
    assert!(!defining_text_demotion_beats_owned_string_snapshot(
        &snapshot, &emit
    ));
    assert!(
        !defining_mixed_owned_emission_beats(&emit, &snapshot),
        "slot count must not be the reason the emit wins"
    );
    let mut reg = crate::analyzer::SignatureRegistry::empty();
    reg.add_function("aging".into(), snapshot);
    let mut refreshed = crate::analyzer::SignatureRegistry::empty();
    refreshed.add_function("aging".into(), emit.clone());
    reg.merge(&refreshed);
    let kept = reg.get_signature("aging").expect("aging");
    assert_eq!(
        kept.emitted_rust_ref_params.as_deref(),
        Some(&[false, false, true, true, true][..])
    );
    // Caller-file snapshot must not clobber the emit.
    let mut caller = crate::analyzer::SignatureRegistry::empty();
    caller.add_function(
        "aging".into(),
        aging_sig(
            "aging",
            vec![
                Type::Vec(Box::new(Type::Custom("Bucket".into()))),
                Type::Reference(Box::new(Type::Vec(Box::new(Type::Custom("Line".into()))))),
                Type::String,
                Type::String,
                Type::String,
            ],
            vec![
                OwnershipMode::Owned,
                OwnershipMode::Borrowed,
                OwnershipMode::Owned,
                OwnershipMode::Owned,
                OwnershipMode::Owned,
            ],
            vec![false, true, false, false, false],
        ),
    );
    reg.merge(&caller);
    assert_eq!(
        reg.get_signature("aging")
            .and_then(|s| s.emitted_rust_ref_params.clone())
            .as_deref(),
        Some(&[false, false, true, true, true][..])
    );
}

#[test]
fn prefer_shared_ref_keeps_user_join_owned_slot_over_strings_join_delimiter() {
    // Isolate reality: interpolation demotes `base` (`[true, false]`) while
    // `Ok(relative)` keeps the second slot owned. Per-arg refresh at idx=1 must
    // not treat runtime `strings::join`'s `&str` delimiter as the same API.
    let local = FunctionSignature {
        name: "join".into(),
        param_types: vec![Type::String, Type::String],
        formal_param_types: vec![Type::String, Type::String],
        param_ownership: vec![OwnershipMode::Owned, OwnershipMode::Owned],
        return_type: Some(Type::Result(Box::new(Type::String), Box::new(Type::String))),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![true, false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    let std = runtime_join();
    let merged = prefer_shared_ref_signature(Some(local.clone()), Some(&std), 1).unwrap();
    assert_eq!(
        merged.name, "join",
        "owned relative slot must not inherit strings::join; got {}",
        merged.name
    );
    let from_std = prefer_shared_ref_signature(Some(std.clone()), Some(&local), 1).unwrap();
    assert_eq!(
        from_std.name, "join",
        "stdlib incumbent must yield to distinct-shape user join; got {}",
        from_std.name
    );
    let mut borrowed_emit = local.clone();
    borrowed_emit.param_ownership = vec![OwnershipMode::Borrowed, OwnershipMode::Borrowed];
    assert_eq!(
        owned_emission_slot_count(&borrowed_emit),
        1,
        "emitted=false String slot counts as owned even if analyzer is Borrowed"
    );
    // shape-mismatched mixed must not beat a different API via slot counts.
    assert!(!defining_mixed_owned_emission_beats(&borrowed_emit, &std));
    let mut same_shape_owned = borrowed_emit.clone();
    same_shape_owned.emitted_rust_ref_params = Some(vec![false, false]);
    assert!(defining_mixed_owned_emission_beats(
        &borrowed_emit,
        &same_shape_owned
    ));
    assert!(
        emitted_owned_arg_contract(&merged, 1),
        "relative must stay owned-emission, got {:?}",
        merged.emitted_rust_ref_params
    );

    let mut local_reg = crate::analyzer::SignatureRegistry::empty();
    local_reg.add_function("join".into(), local.clone());
    let refreshed = refresh_call_site_signature_for_arg(
        Some(local),
        "join",
        1,
        None,
        &local_reg,
        &HashMap::new(),
    )
    .expect("refresh");
    assert_eq!(refreshed.name, "join");
    assert!(
        emitted_owned_arg_contract(&refreshed, 1),
        "refresh(join, idx=1) must keep user owned relative, got {:?}",
        refreshed.emitted_rust_ref_params
    );

    let picked = pick_codegen_refreshed_signature([Some(std.clone()), Some(borrowed_emit.clone())])
        .expect("pick");
    assert_eq!(
        picked.name, "join",
        "first-shared-ref must not keep strings::join over distinct-shape user join; got {}",
        picked.name
    );
    assert!(emitted_owned_arg_contract(&picked, 1));
}

#[test]
fn local_user_join_beats_same_bare_name_stdlib_join() {
    use crate::analyzer::{FunctionSignature, OwnershipMode};
    use crate::parser::Type;

    let user = FunctionSignature {
        name: "join".into(),
        param_types: vec![
            Type::Reference(Box::new(Type::Custom("str".into()))),
            Type::String,
        ],
        formal_param_types: vec![Type::String, Type::String],
        param_ownership: vec![OwnershipMode::Borrowed, OwnershipMode::Owned],
        return_type: Some(Type::String),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![true, false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    let stdlib = FunctionSignature {
        name: "strings::join".into(),
        param_types: vec![
            Type::Reference(Box::new(Type::Vec(Box::new(Type::String)))),
            Type::Reference(Box::new(Type::Custom("str".into()))),
        ],
        formal_param_types: vec![],
        param_ownership: vec![OwnershipMode::Borrowed, OwnershipMode::Borrowed],
        return_type: Some(Type::String),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![true, true]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    let mut local = crate::analyzer::SignatureRegistry::new();
    local.signatures.insert("join".into(), user.clone());
    let picked = local_user_fn_beats_runtime_std_homonym(&local, "join", stdlib);
    assert!(
        crate::codegen::rust::signature_promotion::emitted_owned_arg_contract(&picked, 1),
        "user join relative slot must stay owned, not strings::join &str; got {:?}",
        picked.emitted_rust_ref_params
    );
}

#[test]
fn path_dep_recovered_alias_beats_analyzer_owned_stub_resolution() {
    let recovered = FunctionSignature {
        name: "get".into(),
        param_types: vec![Type::String, Type::String],
        formal_param_types: vec![Type::String, Type::String],
        param_ownership: vec![OwnershipMode::Owned, OwnershipMode::Borrowed],
        return_type: Some(Type::Option(Box::new(Type::String))),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![false, true]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    let stub = FunctionSignature {
        name: "qs_get".into(),
        param_types: vec![Type::String, Type::String],
        formal_param_types: vec![Type::String, Type::String],
        param_ownership: vec![OwnershipMode::Owned, OwnershipMode::Owned],
        return_type: Some(Type::Option(Box::new(Type::String))),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: None,
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    let mut local = crate::analyzer::SignatureRegistry::new();
    local.add_function("qs_get".into(), recovered.clone());
    let picked = local_user_fn_beats_runtime_std_homonym(&local, "qs_get", stub);
    assert_eq!(
        picked.emitted_rust_ref_params.as_deref(),
        Some(&[false, true][..]),
        "path-dep ABI must beat analyzer Owned stub: {picked:#?}"
    );
    assert_eq!(
        picked.param_ownership.get(1),
        Some(&OwnershipMode::Borrowed)
    );
}

#[test]
fn prefer_shared_ref_picks_runtime_str_over_wj_owned_emission() {
    let preferred = Some(wj_owned_join());
    let runtime = runtime_join();
    let merged = prefer_shared_ref_signature(preferred, Some(&runtime), 1).unwrap();
    assert!(
        merged.emitted_rust_ref_params.as_ref().unwrap()[1],
        "runtime &str delimiter must beat WJ owned emission"
    );
    assert!(matches!(
        &merged.param_types[1],
        Type::Reference(inner) if matches!(**inner, Type::Custom(ref n) if n == "str")
    ));
}

#[test]
fn dump_strings_join_sigs() {
    let reg = crate::analyzer::SignatureRegistry::stdlib();
    let primary = reg.get_signature("strings::join").expect("join");
    crate::neprintln!(
        "JOIN ownership={:?} emitted={:?} param_types={:?} formal={:?} expects_owned={}",
        primary.param_ownership,
        primary.emitted_rust_ref_params,
        primary.param_types,
        primary.formal_param_types,
        crate::codegen::rust::string_utilities::call_site_param_expects_owned_string(primary, 1)
    );
    assert!(
        !crate::codegen::rust::string_utilities::call_site_param_expects_owned_string(primary, 1),
        "stdlib join delimiter must not expect owned"
    );
    assert!(
        !crate::codegen::rust::string_utilities::string_literal_needs_to_string(primary, 1),
        "string_literal_needs_to_string must be false for join delimiter"
    );
    let expected = crate::ir::signature_bridge::safety_type_from_signature_param(primary, 1);
    crate::neprintln!("EXPECTED_OWN={:?}", expected.ownership);
    assert!(
        matches!(
            expected.ownership,
            crate::ir::safety_type::OwnedType::Ref(_)
        ),
        "expected Ref for join delimiter, got {:?}",
        expected.ownership
    );
}

#[test]
fn codegen_strings_join_literal_stays_bare() {
    use crate::analyzer::Analyzer;
    use crate::codegen::rust::CodeGenerator;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::CompilationTarget;

    // Return form: return-owned string coerce must not leak into call args.
    let source = r#"
use std::strings
pub fn exercise(parts: Vec<string>) -> string {
    strings.join(parts, "-")
}
"#;
    let mut lexer = Lexer::new(source);
    let tokens = lexer.tokenize_with_locations();
    let parser = Box::leak(Box::new(Parser::new(tokens)));
    let program = Box::leak(Box::new(parser.parse().expect("parse")));
    let mut analyzer = Analyzer::new();
    let (analyzed, registry, _) = analyzer.analyze_program(program).expect("analyze");
    let mut codegen = CodeGenerator::new_for_module(registry, CompilationTarget::Rust);
    codegen.set_global_signature_registry(std::sync::Arc::new(
        crate::analyzer::SignatureRegistry::stdlib().clone(),
    ));
    let generated = codegen.generate_program(program, &analyzed);
    assert!(
        !generated.contains("\"-\".to_string()"),
        "join delimiter must stay bare &str (not Vec::join owned). Got:\n{generated}"
    );
    assert!(
        generated.contains("strings::join"),
        "must lower as strings::join, not a stdlib type method. Got:\n{generated}"
    );
}

#[test]
fn codegen_strings_starts_with_local_must_borrow() {
    use crate::analyzer::Analyzer;
    use crate::codegen::rust::CodeGenerator;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::CompilationTarget;

    // P3.526: runtime `starts_with<S: AsRef<str>>(s, …)` moves an owned `t`
    // unless the call site passes `&t` so later `substring`/`return` can reuse it.
    let source = r#"
use std::strings
fn strip_question(text: string) -> string {
    let t = strings.trim(text)
    if strings.starts_with(t, "?") {
        return strings.substring(t, 1, strings.len(t))
    }
    t
}
"#;
    let mut lexer = Lexer::new(source);
    let tokens = lexer.tokenize_with_locations();
    let parser = Box::leak(Box::new(Parser::new(tokens)));
    let program = Box::leak(Box::new(parser.parse().expect("parse")));
    let mut analyzer = Analyzer::new();
    let (analyzed, registry, _) = analyzer.analyze_program(program).expect("analyze");
    let mut codegen = CodeGenerator::new_for_module(registry, CompilationTarget::Rust);
    codegen.set_global_signature_registry(std::sync::Arc::new(
        crate::analyzer::SignatureRegistry::stdlib().clone(),
    ));
    let generated = codegen.generate_program(program, &analyzed);
    let moves_t = generated.contains("starts_with(t,")
        && !generated.contains("starts_with(&t,")
        && !generated.contains("starts_with(t.as_str()");
    assert!(
        !moves_t,
        "P3.526 starts_with must borrow t so substring/return can reuse it. Got:\n{generated}"
    );
}

#[test]
fn refresh_starts_with_haystack_uses_stdlib_runtime_over_wj_owned_stub() {
    let mut local = crate::analyzer::SignatureRegistry::empty();
    local.add_function(
        "strings::starts_with".into(),
        FunctionSignature {
            name: "strings::starts_with".into(),
            param_types: vec![Type::String, Type::String],
            formal_param_types: vec![Type::String, Type::String],
            param_ownership: vec![OwnershipMode::Owned, OwnershipMode::Owned],
            return_type: Some(Type::Bool),
            return_ownership: OwnershipMode::Owned,
            has_self_receiver: false,
            is_extern: false,
            emitted_rust_ref_params: Some(vec![false, false]),
            string_ref_string_formal_params: None,
            field_extract_params: None,
            forwarding_borrow_params: None,
        },
    );
    let refreshed = refresh_call_site_signature_for_arg(
        local.get_signature("strings::starts_with").cloned(),
        "strings::starts_with",
        0,
        Some(&local),
        &local,
        &HashMap::new(),
    )
    .expect("refresh");
    assert_eq!(
        refreshed
            .emitted_rust_ref_params
            .as_ref()
            .and_then(|f| f.first())
            .copied(),
        Some(true),
        "stdlib runtime AsRef/&str haystack must beat WJ owned stub. Got {:?}",
        refreshed
    );
    assert!(
        crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&refreshed, 0),
        "haystack slot must emit shared ref. Got {:?}",
        refreshed
    );
    assert!(
        !crate::codegen::rust::string_utilities::call_site_param_expects_owned_string(
            &refreshed, 0
        ),
        "haystack must not expect owned String"
    );
}

#[test]
fn refresh_split_delimiter_uses_stdlib_runtime_over_wj_owned_stub() {
    let mut local = crate::analyzer::SignatureRegistry::empty();
    // Simulate multipass analyzing std/strings.wj without layering runtime scan.
    local.add_function(
        "strings::split".into(),
        FunctionSignature {
            name: "strings::split".into(),
            param_types: vec![Type::String, Type::String],
            formal_param_types: vec![Type::String, Type::String],
            param_ownership: vec![OwnershipMode::Owned, OwnershipMode::Owned],
            return_type: Some(Type::Vec(Box::new(Type::String))),
            return_ownership: OwnershipMode::Owned,
            has_self_receiver: false,
            is_extern: false,
            emitted_rust_ref_params: Some(vec![false, false]),
            string_ref_string_formal_params: None,
            field_extract_params: None,
            forwarding_borrow_params: None,
        },
    );
    let refreshed = refresh_call_site_signature_for_arg(
        local.get_signature("strings::split").cloned(),
        "strings::split",
        1,
        Some(&local),
        &local,
        &HashMap::new(),
    )
    .expect("refresh");
    assert_eq!(
        refreshed
            .emitted_rust_ref_params
            .as_ref()
            .and_then(|f| f.get(1))
            .copied(),
        Some(true),
        "stdlib runtime &str delimiter must beat WJ owned stub. Got {:?}",
        refreshed
    );
    assert!(
        !crate::codegen::rust::string_utilities::call_site_param_expects_owned_string(
            &refreshed, 1
        ),
        "delimiter must not expect owned String"
    );
}

#[test]
fn refresh_join_delimiter_uses_runtime_fallback_from_stdlib() {
    let reg = crate::analyzer::SignatureRegistry::stdlib();
    // Simulate WJ-owned shadow (meta / analyzed std.wj).
    let mut local = crate::analyzer::SignatureRegistry::layered(std::sync::Arc::new(reg.clone()));
    local.add_function("strings::join".into(), wj_owned_join());
    let refreshed = refresh_call_site_signature_for_arg(
        Some(wj_owned_join()),
        "strings::join",
        1,
        Some(&local),
        &local,
        &HashMap::new(),
    )
    .expect("refresh");
    assert_eq!(
        refreshed
            .emitted_rust_ref_params
            .as_ref()
            .and_then(|f| f.get(1))
            .copied(),
        Some(true),
        "refresh must prefer runtime &str delimiter. Got {:?}",
        refreshed
    );
    assert!(
        !crate::codegen::rust::string_utilities::call_site_param_expects_owned_string(
            &refreshed, 1
        ),
        "delimiter must not expect owned String"
    );
}

#[test]
fn codegen_strings_join_vec_arg_must_not_clone() {
    use crate::analyzer::Analyzer;
    use crate::codegen::rust::CodeGenerator;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::CompilationTarget;

    let source = r#"
use std::strings
pub fn join_tail(parts: Vec<string>) -> string {
    strings.join(parts, "=")
}
"#;
    let mut lexer = Lexer::new(source);
    let tokens = lexer.tokenize_with_locations();
    let parser = Box::leak(Box::new(Parser::new(tokens)));
    let program = Box::leak(Box::new(parser.parse().expect("parse")));
    let mut analyzer = Analyzer::new();
    let (analyzed, registry, _) = analyzer.analyze_program(program).expect("analyze");
    let mut codegen = CodeGenerator::new_for_module(registry, CompilationTarget::Rust);
    codegen.set_global_signature_registry(std::sync::Arc::new(
        crate::analyzer::SignatureRegistry::stdlib().clone(),
    ));
    let generated = codegen.generate_program(program, &analyzed);
    assert!(
        !generated.contains("parts.clone()"),
        "Vec into strings::join(&[String]) must not clone (runtime module ≠ Type::method). Got:\n{generated}"
    );
    assert!(
        generated.contains("strings::join(&parts") || generated.contains("strings::join(parts,"),
        "expected shared borrow into join. Got:\n{generated}"
    );
}

#[test]
fn skip_stale_borrow_peels_user_join_owned_slot_despite_stdlib_join() {
    use crate::codegen::rust::call_site_borrow::skip_stale_borrow_on_owned_user_free_fn_with_global;

    let user = FunctionSignature {
        name: "join".into(),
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
        forwarding_borrow_params: Some(vec![false, true]),
    };
    let mut local = crate::analyzer::SignatureRegistry::empty();
    local.add_function("join".into(), user.clone());
    let stdlib = crate::analyzer::SignatureRegistry::stdlib();
    let std = stdlib
        .get_signature("join")
        .or_else(|| stdlib.get_signature("strings::join"))
        .cloned()
        .unwrap_or_else(runtime_join);
    assert!(
        user_owned_slot_beats_stdlib_homonym(&user, &std, 1),
        "user join relative must beat strings::join delimiter"
    );
    assert!(
        skip_stale_borrow_on_owned_user_free_fn_with_global(
            &local,
            Some(stdlib),
            "join",
            &std,
            1,
            1,
            "join",
        ),
        "skip_stale must peel &relative even when call_sig is strings::join"
    );
}

#[test]
fn codegen_user_join_must_not_borrow_owned_relative() {
    use crate::analyzer::Analyzer;
    use crate::codegen::rust::CodeGenerator;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::CompilationTarget;

    let source = r#"
use std::strings

pub fn join(base: string, relative: string) -> Result<string, string> {
    if strings.contains(relative, "://") {
        return Ok(relative)
    }
    let mut parts = Vec::new()
    parts.push("x")
    let _ = strings.join(parts, "/")
    Ok("${base}/${relative}")
}

pub fn resolve() -> string {
    let base = "https://example.com/a/b"
    let relative = "c"
    match join(base, relative) {
        Ok(out) => out,
        Err(e) => e,
    }
}
"#;
    let mut lexer = Lexer::new(source);
    let tokens = lexer.tokenize_with_locations();
    let parser = Box::leak(Box::new(Parser::new(tokens)));
    let program = Box::leak(Box::new(parser.parse().expect("parse")));
    let mut analyzer = Analyzer::new();
    let (analyzed, registry, _) = analyzer.analyze_program(program).expect("analyze");
    let join_sig = registry.get_signature("join").cloned();
    assert!(
        join_sig.as_ref().is_some_and(|s| {
            !signature_is_wj_std_stub_or_runtime_qualified(s)
                && matches!(s.param_ownership.get(1), Some(OwnershipMode::Owned))
                && s.formal_param_types.get(1).is_some_and(|t| {
                    matches!(t, Type::String)
                        || crate::codegen::rust::types::is_windjammer_text_type(t)
                })
        }),
        "analyzer registry join must be user (string, string), got {:#?}",
        join_sig
    );
    let mut codegen = CodeGenerator::new_for_module(registry, CompilationTarget::Rust);
    codegen.set_global_signature_registry(std::sync::Arc::new(
        crate::analyzer::SignatureRegistry::stdlib().clone(),
    ));
    let refreshed = codegen
        .refresh_call_site_signature_for_arg(join_sig.clone(), "join", 1)
        .expect("refresh");
    assert_eq!(
        refreshed.name, "join",
        "refresh(join,1) must keep user join, got {:#?}",
        refreshed
    );
    assert!(
        matches!(refreshed.param_ownership.get(1), Some(OwnershipMode::Owned)),
        "refresh(join,1) relative must stay Owned, got {:#?}",
        refreshed
    );
    let generated = codegen.generate_program(program, &analyzed);
    assert!(
        codegen.imported_runtime_qualified_callee("join").is_none(),
        "local user join must shadow use std::strings → strings::join lookup"
    );
    let ok_call = generated.contains("join(base, relative)")
        || generated.contains("join(base.clone(), relative.clone())")
        || generated.contains("join(&base, relative)")
        || generated.contains("join(&base, relative.to_string())")
        || generated.contains("join(&base, relative.clone())");
    assert!(
        ok_call && !generated.contains("join(&base, &relative)"),
        "user join must not borrow owned relative. registry={join_sig:#?} refresh={refreshed:#?}\n{generated}"
    );
}

#[test]
fn refresh_call_site_prefers_global_bare_pass_demotion_over_importer_stub() {
    use crate::analyzer::{FunctionSignature, OwnershipMode};
    use crate::parser::Type;

    let demoted = FunctionSignature {
        name: "sf1_cli::run_parquet_load".into(),
        param_types: vec![
            Type::String,
            Type::String,
            Type::Custom("u64".into()),
            Type::Custom("u64".into()),
            Type::Custom("bool".into()),
        ],
        formal_param_types: vec![Type::String, Type::String],
        param_ownership: vec![
            OwnershipMode::Borrowed,
            OwnershipMode::Borrowed,
            OwnershipMode::Owned,
            OwnershipMode::Owned,
            OwnershipMode::Owned,
        ],
        return_type: Some(Type::Custom("u64".into())),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![true, true, false, false, false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };

    let importer_stub = FunctionSignature {
        name: "run_parquet_load".into(),
        param_types: demoted.param_types.clone(),
        formal_param_types: demoted.formal_param_types.clone(),
        param_ownership: demoted.param_ownership.clone(),
        return_type: demoted.return_type.clone(),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![false, false, false, false, false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };

    let mut global = crate::analyzer::SignatureRegistry::new();
    global
        .signatures
        .insert("sf1_cli::run_parquet_load".into(), demoted.clone());
    global.signatures.insert("run_parquet_load".into(), demoted);

    let mut local = crate::analyzer::SignatureRegistry::new();
    local
        .signatures
        .insert("run_parquet_load".into(), importer_stub.clone());

    let refreshed = refresh_call_site_signature_for_arg(
        Some(importer_stub),
        "run_parquet_load",
        0,
        Some(&global),
        &local,
        &HashMap::new(),
    )
    .expect("refresh");
    assert!(
        crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&refreshed, 0),
        "global bare-pass demotion must win at import call sites"
    );
}

#[test]
fn local_user_fn_homonym_keeps_global_bare_pass_when_bare_names_match() {
    use crate::analyzer::{FunctionSignature, OwnershipMode};
    use crate::parser::Type;

    let demoted = FunctionSignature {
        name: "run_parquet_load".into(),
        param_types: vec![
            Type::Reference(Box::new(Type::String)),
            Type::Reference(Box::new(Type::String)),
            Type::Custom("u64".into()),
            Type::Custom("u64".into()),
            Type::Custom("bool".into()),
        ],
        formal_param_types: vec![Type::String, Type::String],
        param_ownership: vec![
            OwnershipMode::Borrowed,
            OwnershipMode::Borrowed,
            OwnershipMode::Owned,
            OwnershipMode::Owned,
            OwnershipMode::Owned,
        ],
        return_type: Some(Type::Custom("u64".into())),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![true, true, false, false, false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };

    let importer_stub = FunctionSignature {
        name: "run_parquet_load".into(),
        param_types: demoted.param_types.clone(),
        formal_param_types: demoted.formal_param_types.clone(),
        param_ownership: demoted.param_ownership.clone(),
        return_type: demoted.return_type.clone(),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![false, false, false, false, false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };

    let mut local = crate::analyzer::SignatureRegistry::new();
    local
        .signatures
        .insert("run_parquet_load".into(), importer_stub);

    let picked =
        local_user_fn_beats_runtime_std_homonym(&local, "run_parquet_load", demoted.clone());
    assert!(
        crate::ir::emission_contract::callee_emits_shared_rust_ref_param(&picked, 0),
        "same bare name: global demotion must beat importer stub"
    );
}

#[test]
fn refresh_call_site_prefers_global_mut_bare_pass_demotion_over_importer_stub() {
    use crate::analyzer::{FunctionSignature, OwnershipMode};
    use crate::parser::Type;

    let demoted = FunctionSignature {
        name: "take_out_edges".into(),
        param_types: vec![Type::MutableReference(Box::new(Type::Custom(
            "DenseCsr".into(),
        )))],
        formal_param_types: vec![Type::Custom("DenseCsr".into())],
        param_ownership: vec![OwnershipMode::MutBorrowed],
        return_type: Some(Type::Custom("GraphOutEdgesCopy".into())),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };

    let importer_stub = FunctionSignature {
        name: "take_out_edges".into(),
        param_types: vec![Type::Custom("DenseCsr".into())],
        formal_param_types: vec![Type::Custom("DenseCsr".into())],
        param_ownership: vec![OwnershipMode::Owned],
        return_type: demoted.return_type.clone(),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![false]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };

    let mut global = crate::analyzer::SignatureRegistry::new();
    global
        .signatures
        .insert("take_out_edges".into(), demoted.clone());

    let mut local = crate::analyzer::SignatureRegistry::new();
    local
        .signatures
        .insert("take_out_edges".into(), importer_stub.clone());

    let refreshed = refresh_call_site_signature_for_arg(
        Some(importer_stub),
        "take_out_edges",
        0,
        Some(&global),
        &local,
        &HashMap::new(),
    )
    .expect("refresh");
    assert!(
        refreshed
            .param_types
            .first()
            .is_some_and(|t| { matches!(t, Type::MutableReference(_)) }),
        "global mut bare-pass demotion must win at import call sites"
    );
}
