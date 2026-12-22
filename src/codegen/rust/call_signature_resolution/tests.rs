use super::*;
use crate::analyzer::{OwnershipMode, SignatureRegistry};
use crate::parser::Type;

fn make_sig(name: &str, param_count: usize, has_self: bool) -> FunctionSignature {
    FunctionSignature {
        name: name.to_string(),
        param_types: vec![Type::Custom("i32".into()); param_count],
        formal_param_types: vec![],

        param_ownership: vec![OwnershipMode::Owned; param_count + if has_self { 1 } else { 0 }],
        return_type: None,
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: has_self,
        is_extern: false,
        emitted_rust_ref_params: None,
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    }
}

fn make_sig_with_types(name: &str, types: Vec<Type>, has_self: bool) -> FunctionSignature {
    let ownership_len = types.len() + if has_self { 1 } else { 0 };
    FunctionSignature {
        name: name.to_string(),
        param_types: types,
        formal_param_types: vec![],

        param_ownership: vec![OwnershipMode::Owned; ownership_len],
        return_type: None,
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: has_self,
        is_extern: false,
        emitted_rust_ref_params: None,
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    }
}

fn empty_aliases() -> HashMap<String, String> {
    HashMap::new()
}

#[test]
fn same_name_sibling_import_refresh_keys_include_bare_defining_fn() {
    let keys = codegen_refresh_lookup_keys("json_cors_error", "http::json_cors_error", true, true);
    assert_eq!(
        keys,
        vec![
            "http::json_cors_error".to_string(),
            "json_cors_error".to_string()
        ]
    );
}

#[test]
fn renamed_import_alias_refresh_keys_stay_remapped_only() {
    let keys = codegen_refresh_lookup_keys("qs_get", "wj_querystring::get", true, true);
    assert_eq!(keys, vec!["wj_querystring::get".to_string()]);
}

#[test]
fn caller_module_affinity_picks_local_audiochannel_new() {
    let mut reg = SignatureRegistry::empty();
    // Sibling mixer: string second formal (wrong for audio_mixer callers).
    reg.add_function(
        "audio::mixer::AudioChannel::new".into(),
        make_sig_with_types("new", vec![Type::Int32, Type::String], false),
    );
    // Bare collision key often overwritten by last writer.
    reg.add_function(
        "AudioChannel::new".into(),
        make_sig_with_types("new", vec![Type::Int32, Type::String], false),
    );
    // Local audio_mixer: i32 priority formal.
    reg.add_function(
        "audio::audio_mixer::AudioChannel::new".into(),
        make_sig_with_types("new", vec![Type::Int32, Type::Int32], false),
    );

    assert_eq!(
        module_path_affinity(
            "audio::audio_mixer",
            "audio::audio_mixer::AudioChannel::new"
        ),
        200
    );
    assert_eq!(
        module_path_affinity("audio::audio_mixer", "audio::mixer::AudioChannel::new"),
        1
    );
    assert_eq!(
        module_path_affinity("audio_mixer", "audio::audio_mixer::AudioChannel::new"),
        50
    );
    assert_eq!(
        module_path_affinity("audio_mixer", "audio::mixer::AudioChannel::new"),
        0
    );

    let resolved = resolve_call_signature(
        &reg,
        "AudioChannel::new",
        Some("AudioChannel"),
        2,
        &empty_aliases(),
        &empty_aliases(),
        Some("audio::audio_mixer"),
    )
    .expect("resolve AudioChannel::new");
    assert!(
        matches!(resolved.sig.param_types.get(1), Some(Type::Int32)),
        "caller-module affinity must pick i32 priority formal, got {:?}",
        resolved.sig.param_types
    );
    assert!(
        resolved.qualified_key.contains("audio_mixer"),
        "expected audio_mixer key, got {}",
        resolved.qualified_key
    );

    let stem_resolved = resolve_call_signature(
        &reg,
        "AudioChannel::new",
        Some("AudioChannel"),
        2,
        &empty_aliases(),
        &empty_aliases(),
        Some("audio_mixer"),
    )
    .expect("stem-only resolve");
    assert!(
        matches!(stem_resolved.sig.param_types.get(1), Some(Type::Int32)),
        "file-stem affinity must pick i32 priority, got {:?}",
        stem_resolved.sig.param_types
    );

    // Local bare leaf key (String) must not beat global module-qualified i32 via
    // pick_best's local-first default (IR / resolve_method path).
    let mut local = SignatureRegistry::empty();
    local.add_function(
        "AudioChannel::new".into(),
        make_sig_with_types("new", vec![Type::Int32, Type::String], false),
    );
    let mut global = SignatureRegistry::empty();
    global.add_function(
        "audio::mixer::AudioChannel::new".into(),
        make_sig_with_types("new", vec![Type::Int32, Type::String], false),
    );
    global.add_function(
        "audio::audio_mixer::AudioChannel::new".into(),
        make_sig_with_types("new", vec![Type::Int32, Type::Int32], false),
    );
    let cross = resolve_method_for_call_site_in_module(
        &local,
        Some(&global),
        "AudioChannel",
        "new",
        2,
        Some("audio::audio_mixer"),
    )
    .expect("cross local/global resolve");
    assert!(
        matches!(cross.sig.param_types.get(1), Some(Type::Int32)),
        "global module affinity must beat local bare String formal, got {:?} key={}",
        cross.sig.param_types,
        cross.qualified_key
    );
}

#[test]
fn exact_qualified_match() {
    let mut reg = SignatureRegistry::new();
    reg.add_function("Vec::push".into(), make_sig("push", 1, true));

    let result = resolve_call_signature(
        &reg,
        "Vec::push",
        None,
        1,
        &empty_aliases(),
        &empty_aliases(),
        None,
    );
    assert!(result.is_some());
    let r = result.unwrap();
    assert_eq!(r.resolution_method, ResolutionMethod::ExactQualified);
    assert_eq!(r.qualified_key, "Vec::push");
}

#[test]
fn receiver_qualified_match() {
    let mut reg = SignatureRegistry::new();
    reg.add_function("Emitter::new".into(), make_sig("new", 2, false));

    let result = resolve_call_signature(
        &reg,
        "new",
        Some("Emitter"),
        2,
        &empty_aliases(),
        &empty_aliases(),
        None,
    );
    assert!(result.is_some());
    let r = result.unwrap();
    assert_eq!(r.resolution_method, ResolutionMethod::ReceiverQualified);
}

#[test]
fn bare_name_never_matches_wrong_type() {
    let mut reg = SignatureRegistry::new();
    // Vec3::new takes 3 f32 args
    reg.add_function(
        "Vec3::new".into(),
        make_sig_with_types(
            "new",
            vec![
                Type::Custom("f32".into()),
                Type::Custom("f32".into()),
                Type::Custom("f32".into()),
            ],
            false,
        ),
    );
    // Emitter::new takes 2 args (Vec3, i32)
    reg.add_function(
        "Emitter::new".into(),
        make_sig_with_types(
            "new",
            vec![Type::Custom("Vec3".into()), Type::Custom("i32".into())],
            false,
        ),
    );

    // Looking up "new" bare with 2 args should NOT match Vec3::new (3 args)
    // and SHOULD match Emitter::new (2 args) via arg-count validation
    let result = resolve_call_signature(
        &reg,
        "Emitter::new",
        None,
        2,
        &empty_aliases(),
        &empty_aliases(),
        None,
    );
    assert!(result.is_some());
    let r = result.unwrap();
    assert_eq!(r.qualified_key, "Emitter::new");
    assert!(!r
        .sig
        .param_types
        .iter()
        .any(|t| matches!(t, Type::Custom(n) if n == "f32")));
}

#[test]
fn module_alias_resolution() {
    let mut reg = SignatureRegistry::new();
    reg.add_function(
        "gpu_safe::load_shader".into(),
        make_sig("load_shader", 1, false),
    );

    let mut aliases = HashMap::new();
    aliases.insert("gpu".into(), "gpu_safe".into());

    let result = resolve_call_signature(
        &reg,
        "gpu::load_shader",
        None,
        1,
        &aliases,
        &empty_aliases(),
        None,
    );
    assert!(result.is_some());
    let r = result.unwrap();
    assert_eq!(r.resolution_method, ResolutionMethod::ModuleAlias);
}

#[test]
fn apply_trait_owned_string_skips_static_associated_methods() {
    let mut global = SignatureRegistry::new();
    global.add_function(
        "Squad::new".into(),
        FunctionSignature {
            name: "new".into(),
            param_types: vec![Type::String, Type::String],
            formal_param_types: vec![Type::String, Type::String],
            param_ownership: vec![OwnershipMode::Owned, OwnershipMode::Owned],
            return_type: Some(Type::Custom("Squad".into())),
            return_ownership: OwnershipMode::Owned,
            has_self_receiver: false,
            is_extern: false,
            emitted_rust_ref_params: None,
            string_ref_string_formal_params: None,
            field_extract_params: None,
            forwarding_borrow_params: None,
        },
    );

    let mut sig = FunctionSignature {
        name: "new".into(),
        param_types: vec![
            Type::Reference(Box::new(Type::Custom("str".into()))),
            Type::Reference(Box::new(Type::Custom("str".into()))),
        ],
        formal_param_types: vec![Type::String, Type::String],
        param_ownership: vec![OwnershipMode::Borrowed, OwnershipMode::Borrowed],
        return_type: Some(Type::Custom("Squad".into())),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: None,
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };

    apply_trait_owned_string_call_site_contracts(&global, "new", &mut sig);
    assert!(
        sig.param_types
            .iter()
            .all(|t| { crate::codegen::rust::string_utilities::param_is_rust_str_ref(t) }),
        "static impl must keep converged &str despite global owned stub"
    );
}

#[test]
fn apply_trait_owned_string_restores_polluted_str_ref_on_trait_key() {
    let mut global = SignatureRegistry::new();
    global.record_trait_method_key("CredentialAuthenticator::authenticate".into());
    global.add_function(
        "CredentialAuthenticator::authenticate".into(),
        FunctionSignature {
            name: "authenticate".into(),
            param_types: vec![
                Type::Custom("Self".into()),
                Type::String,
                Type::Reference(Box::new(Type::Custom("str".into()))),
            ],
            formal_param_types: vec![
                Type::Custom("Self".into()),
                Type::String,
                Type::Reference(Box::new(Type::Custom("str".into()))),
            ],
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
        },
    );

    let mut sig = FunctionSignature {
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

    apply_trait_owned_string_call_site_contracts(&global, "authenticate", &mut sig);
    assert_eq!(
        sig.param_ownership.get(2),
        Some(&OwnershipMode::Owned),
        "trait AST string must beat impl-body &str on password"
    );
    assert_eq!(sig.param_types.get(2), Some(&Type::String));
    assert_eq!(
        sig.emitted_rust_ref_params
            .as_ref()
            .and_then(|f| f.get(2))
            .copied(),
        Some(false)
    );
    assert!(
        global_trait_owned_plain_string_arg(&global, "authenticate", 1),
        "password arg must be owned on the trait key"
    );
}

#[test]
fn apply_trait_owned_string_finds_module_qualified_alias_and_local_only_registry() {
    let mut local = SignatureRegistry::new();
    local.record_trait_method_key("CredentialAuthenticator::authenticate".into());
    local.add_function(
        "ports::CredentialAuthenticator::authenticate".into(),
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
            emitted_rust_ref_params: None,
            string_ref_string_formal_params: None,
            field_extract_params: None,
            forwarding_borrow_params: None,
        },
    );
    assert!(
        local.is_trait_method_key("ports::CredentialAuthenticator::authenticate"),
        "module-qualified alias must match recorded Trait::method key"
    );
    assert!(global_trait_owned_plain_string_arg(
        &local,
        "authenticate",
        1
    ));

    let mut sig = FunctionSignature {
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
    apply_trait_owned_string_call_site_contracts(&local, "authenticate", &mut sig);
    assert_eq!(
        sig.param_ownership.get(2),
        Some(&OwnershipMode::Owned),
        "local-only trait alias must restore owned password"
    );
    assert_eq!(sig.param_types.get(2), Some(&Type::String));
    assert_eq!(
        sig.emitted_rust_ref_params
            .as_ref()
            .and_then(|f| f.get(2))
            .copied(),
        Some(false)
    );
}

#[test]
fn write_back_restores_trait_impl_not_inherent_homonym() {
    let mut registry = SignatureRegistry::new();
    registry.record_trait_method_key("ReportReader::report_lines".into());
    registry.add_function(
        "ReportReader::report_lines".into(),
        FunctionSignature {
            name: "report_lines".into(),
            param_types: vec![Type::Custom("Self".into()), Type::String],
            formal_param_types: vec![Type::Custom("Self".into()), Type::String],
            param_ownership: vec![OwnershipMode::Borrowed, OwnershipMode::Owned],
            return_type: None,
            return_ownership: OwnershipMode::Owned,
            has_self_receiver: true,
            is_extern: false,
            emitted_rust_ref_params: None,
            string_ref_string_formal_params: None,
            field_extract_params: None,
            forwarding_borrow_params: None,
        },
    );
    let borrowed_slug = FunctionSignature {
        name: "SeedReader::report_lines".into(),
        param_types: vec![
            Type::Custom("Self".into()),
            Type::Reference(Box::new(Type::Custom("str".into()))),
        ],
        formal_param_types: vec![Type::Custom("Self".into()), Type::String],
        param_ownership: vec![OwnershipMode::Borrowed, OwnershipMode::Borrowed],
        return_type: None,
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: true,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![false, true]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    registry.add_function("SeedReader::report_lines".into(), borrowed_slug.clone());
    registry.add_function("DbReportReader::report_lines".into(), borrowed_slug);
    registry.record_trait_impl_method_key("SeedReader::report_lines".into(), Some("ReportReader"));

    write_back_trait_owned_string_to_impls(&mut registry);

    let impl_sig = registry
        .get_signature("SeedReader::report_lines")
        .expect("trait impl key");
    assert_eq!(
        impl_sig.param_ownership.get(1),
        Some(&OwnershipMode::Owned),
        "trait impl must receive owned string write-back"
    );
    assert_eq!(impl_sig.param_types.get(1), Some(&Type::String));

    let inherent = registry
        .get_signature("DbReportReader::report_lines")
        .expect("inherent homonym");
    assert_eq!(
        inherent.param_ownership.get(1),
        Some(&OwnershipMode::Borrowed),
        "inherent report_lines must keep body-converged &str"
    );
}

#[test]
fn normalize_preserves_body_converged_borrow_for_instance_methods() {
    let mut sig = FunctionSignature {
        name: "DbReportReader::report_lines".into(),
        param_types: vec![
            Type::Custom("Self".into()),
            Type::Reference(Box::new(Type::Custom("str".into()))),
        ],
        formal_param_types: vec![Type::Custom("Self".into()), Type::String],
        param_ownership: vec![OwnershipMode::Borrowed, OwnershipMode::Borrowed],
        return_type: Some(Type::Parameterized(
            "Vec".into(),
            vec![Type::Custom("ReportLine".into())],
        )),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: true,
        is_extern: false,
        emitted_rust_ref_params: None,
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    normalize_owned_string_formal_for_call_site(&mut sig);
    // Body analysis converged to &str + Borrowed → normalization preserves borrow.
    // Instance methods with body-converged &str should NOT upgrade to owned.
    assert_eq!(
        sig.param_types.get(1),
        Some(&Type::Reference(Box::new(Type::Custom("str".into())))),
        "body-converged &str must NOT be upgraded for instance methods"
    );
}

#[test]
fn impl_method_str_ref_wins_over_stale_owned_metadata() {
    let sig = FunctionSignature {
        name: "Squad::new".into(),
        param_types: vec![
            Type::Reference(Box::new(Type::Custom("str".into()))),
            Type::Reference(Box::new(Type::Custom("str".into()))),
        ],
        formal_param_types: vec![Type::String, Type::String],
        param_ownership: vec![OwnershipMode::Owned, OwnershipMode::Owned],
        return_type: Some(Type::Custom("Squad".into())),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: None,
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    assert_eq!(
        effective_param_ownership_for_arg(&sig, 0),
        OwnershipMode::Borrowed,
        "converged &str param_types must borrow at call site even if param_ownership is stale Owned"
    );
    let mut normalized = sig.clone();
    normalize_owned_string_formal_for_call_site(&mut normalized);
    assert!(
        normalized
            .param_types
            .iter()
            .all(|t| { crate::codegen::rust::string_utilities::param_is_rust_str_ref(t) }),
        "normalize must not upgrade converged &str impl params to String"
    );
}

#[test]
fn associated_plain_string_formal_owned_at_call_site_despite_body_borrow() {
    let sig = FunctionSignature {
        name: "EnvAccountReader::list_accounts".into(),
        param_types: vec![Type::Custom("Self".into()), Type::String],
        formal_param_types: vec![Type::Custom("Self".into()), Type::String],
        param_ownership: vec![OwnershipMode::Borrowed, OwnershipMode::Borrowed],
        return_type: Some(Type::Parameterized(
            "Vec".into(),
            vec![Type::Custom("Account".into())],
        )),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: true,
        is_extern: false,
        emitted_rust_ref_params: None,
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    assert_eq!(
        effective_param_ownership_for_arg(&sig, 0),
        OwnershipMode::Owned,
        "plain string trait formal must pass owned String at call site"
    );
}

#[test]
fn callee_user_arg_expects_mut_borrow_for_mutable_raw_pointer_formal() {
    let sig = FunctionSignature {
        name: "get_value".into(),
        param_types: vec![Type::RawPointer {
            mutable: true,
            pointee: Box::new(Type::Float),
        }],
        formal_param_types: vec![Type::RawPointer {
            mutable: true,
            pointee: Box::new(Type::Float),
        }],
        param_ownership: vec![OwnershipMode::Owned],
        return_type: None,
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: true,
        emitted_rust_ref_params: None,
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    assert!(
        callee_user_arg_expects_mut_borrow(&sig, 0),
        "*mut T extern formals must request &mut at call sites"
    );
    assert!(
        !callee_user_arg_expects_mut_borrow(
            &FunctionSignature {
                param_types: vec![Type::RawPointer {
                    mutable: false,
                    pointee: Box::new(Type::Float),
                }],
                formal_param_types: vec![Type::RawPointer {
                    mutable: false,
                    pointee: Box::new(Type::Float),
                }],
                ..sig
            },
            0
        ),
        "*const T must not request &mut"
    );
}

#[test]
fn arg_count_mismatch_rejects() {
    let mut reg = SignatureRegistry::new();
    reg.add_function("Foo::new".into(), make_sig("new", 3, false));

    // Call with 2 args should NOT match a 3-param signature
    let result = resolve_call_signature(
        &reg,
        "Foo::new",
        None,
        2,
        &empty_aliases(),
        &empty_aliases(),
        None,
    );
    assert!(result.is_none());
}

#[test]
fn collision_detected() {
    let mut reg = SignatureRegistry::new();
    reg.add_function(
        "Emitter::new".into(),
        make_sig_with_types(
            "new",
            vec![Type::Custom("Vec3".into()), Type::Custom("i32".into())],
            false,
        ),
    );
    reg.add_function(
        "Emitter::new".into(),
        make_sig_with_types(
            "new",
            vec![Type::Custom("f32".into()), Type::Custom("f32".into())],
            false,
        ),
    );

    let result = resolve_call_signature(
        &reg,
        "Emitter::new",
        None,
        2,
        &empty_aliases(),
        &empty_aliases(),
        None,
    );
    assert!(result.is_some());
    assert!(result.unwrap().has_collision);
}

#[test]
fn user_module_qualified_call_skips_bare_homonym_refresh() {
    assert!(qualified_callee_skips_bare_homonym_lookup(
        "draw::draw_text"
    ));
    assert!(qualified_callee_skips_bare_homonym_lookup("hud::draw_text"));
    assert!(!qualified_callee_skips_bare_homonym_lookup("draw_text"));
}

#[test]
fn progressive_qualified_match() {
    let mut reg = SignatureRegistry::new();
    reg.add_function(
        "rendering::Camera::update".into(),
        make_sig("update", 1, true),
    );

    let result = resolve_call_signature(
        &reg,
        "scene::rendering::Camera::update",
        None,
        1,
        &empty_aliases(),
        &empty_aliases(),
        None,
    );
    assert!(result.is_some());
    let r = result.unwrap();
    assert_eq!(r.resolution_method, ResolutionMethod::ProgressiveQualified);
}

#[test]
fn static_impl_readonly_string_param_is_borrowed_in_registry() {
    use crate::analyzer::Analyzer;
    use crate::lexer::Lexer;
    use crate::parser::Parser;

    let source = r#"
impl BuildFingerprint {
    fn collect_wj_files(dir: string) -> Vec<string> {
        Vec::new()
    }

    fn hash_files(files: Vec<string>) -> u64 {
        0
    }
}
"#;
    let mut lexer = Lexer::new(source);
    let tokens = lexer.tokenize_with_locations();
    let mut parser = Parser::new(tokens);
    let program = parser.parse().expect("parse");
    let mut analyzer = Analyzer::new();
    let (_, registry, _) = analyzer.analyze_program(&program).expect("analyze");

    let collect = registry
        .get_signature("BuildFingerprint::collect_wj_files")
        .expect("collect_wj_files sig");
    assert_eq!(
        effective_param_ownership(collect, 0),
        OwnershipMode::Borrowed,
        "dir param types={:?} ownership={:?}",
        collect.param_types,
        collect.param_ownership
    );

    let hash = registry
        .get_signature("BuildFingerprint::hash_files")
        .expect("hash_files sig");
    assert_eq!(
        effective_param_ownership(hash, 0),
        OwnershipMode::Borrowed,
        "files param types={:?} ownership={:?}",
        hash.param_types,
        hash.param_ownership
    );

    let resolved = resolve_call_signature(
        &registry,
        "BuildFingerprint::collect_wj_files",
        Some("BuildFingerprint"),
        1,
        &empty_aliases(),
        &empty_aliases(),
        None,
    );
    assert!(
        resolved.is_some(),
        "qualified static impl method must resolve in registry"
    );
}

#[test]
fn owned_string_formal_is_owned_at_call_site_despite_str_ref_param_types() {
    let sig = FunctionSignature {
        name: "SeedAccountReader::list_accounts".to_string(),
        param_types: vec![
            Type::Custom("Self".into()),
            Type::Reference(Box::new(Type::Custom("str".into()))),
        ],
        formal_param_types: vec![Type::Custom("Self".into()), Type::String],
        param_ownership: vec![OwnershipMode::Borrowed, OwnershipMode::Owned],
        return_type: Some(Type::Parameterized(
            "Vec".into(),
            vec![Type::Custom("Account".into())],
        )),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: true,
        is_extern: false,
        emitted_rust_ref_params: None,
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    assert_eq!(
        effective_param_ownership(&sig, 1),
        OwnershipMode::Owned,
        "trait owned string formal passes String by value even when body converged param_types to &str"
    );
}

#[test]
fn stale_borrowed_metadata_on_owned_struct_param_is_owned() {
    let sig = FunctionSignature {
        name: "svo64_convert::voxelgrid_to_svo64_flat".to_string(),
        param_types: vec![Type::Custom("VoxelGrid".to_string())],
        formal_param_types: vec![],

        param_ownership: vec![OwnershipMode::Borrowed],
        return_type: Some(Type::Parameterized(
            "Vec".to_string(),
            vec![Type::Custom("u32".to_string())],
        )),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: None,
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    assert!(
        param_type_is_owned_non_text(&sig, 0),
        "Custom(VoxelGrid) without Reference is owned at call site"
    );
    assert_eq!(
        effective_param_ownership(&sig, 0),
        OwnershipMode::Borrowed,
        "stale Borrowed in param_ownership still reports Borrowed for legacy paths"
    );
}

#[test]
fn stale_mut_borrowed_on_owned_struct_formal_passes_by_value() {
    let sig = FunctionSignature {
        name: "composition::handlers::create_journal_entry".to_string(),
        param_types: vec![Type::Custom("AppDeps".to_string())],
        formal_param_types: vec![Type::Custom("AppDeps".to_string())],
        param_ownership: vec![OwnershipMode::MutBorrowed],
        return_type: Some(Type::Custom("PostedJournalEntry".to_string())),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: None,
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    assert_eq!(
        effective_param_ownership(&sig, 0),
        OwnershipMode::Owned,
        "owned non-ref formals pass by value even when body analysis marked MutBorrowed"
    );
}

#[test]
fn reference_wrapped_user_type_borrows_despite_stale_owned_metadata() {
    let sig = FunctionSignature {
        name: "MemoryEngine::get".to_string(),
        param_types: vec![
            Type::Custom("Self".into()),
            Type::Reference(Box::new(Type::Custom("Key".into()))),
        ],
        formal_param_types: vec![Type::Custom("Self".into()), Type::Custom("Key".into())],
        param_ownership: vec![OwnershipMode::Borrowed, OwnershipMode::Owned],
        return_type: Some(Type::Custom("i64".into())),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: true,
        is_extern: false,
        emitted_rust_ref_params: None,
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    assert_eq!(
        effective_param_ownership(&sig, 1),
        OwnershipMode::Borrowed,
        "body-converged Reference(Key) must borrow at call site even when param_ownership is stale Owned"
    );
}

#[test]
fn reference_wrapped_struct_param_is_borrowed() {
    let sig = FunctionSignature {
        name: "QuestManager::update_objective_progress".to_string(),
        param_types: vec![Type::Reference(Box::new(Type::Custom(
            "QuestId".to_string(),
        )))],
        formal_param_types: vec![],

        param_ownership: vec![OwnershipMode::Borrowed],
        return_type: None,
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: None,
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    assert_eq!(effective_param_ownership(&sig, 0), OwnershipMode::Borrowed,);
    assert!(
        !param_type_is_owned_non_text(&sig, 0),
        "Reference(QuestId) is not owned"
    );
}

#[test]
fn reference_wrapped_vec_honors_borrow_despite_stale_owned_metadata() {
    let vec_ty = Type::Parameterized("Vec".into(), vec![Type::Custom("u8".into())]);
    let sig = FunctionSignature {
        name: "ComponentRegistry::add".to_string(),
        param_types: vec![
            Type::Custom("Self".into()),
            Type::Custom("i64".into()),
            Type::Custom("ComponentId".into()),
            Type::Reference(Box::new(vec_ty.clone())),
        ],
        formal_param_types: vec![
            Type::Custom("Self".into()),
            Type::Custom("i64".into()),
            Type::Custom("ComponentId".into()),
            vec_ty,
        ],
        param_ownership: vec![
            OwnershipMode::Borrowed,
            OwnershipMode::Owned,
            OwnershipMode::Owned,
            OwnershipMode::Owned,
        ],
        return_type: None,
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: true,
        is_extern: false,
        emitted_rust_ref_params: None,
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    assert_eq!(
        effective_param_ownership(&sig, 3),
        OwnershipMode::Borrowed,
        "Reference(Vec) wrapper must win over stale Owned param_ownership"
    );
}

#[test]
fn strip_collision_blocked_removes_full_to_string_suffix() {
    let mut s = r#""recover".to_string()"#.to_string();
    strip_collision_blocked_call_site_coercions(&mut s);
    assert_eq!(s, r#""recover""#);
}
