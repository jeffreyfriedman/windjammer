use super::hint_collection::callee_registry_keys;
use super::*;
use crate::analyzer::FunctionSignature;
use crate::lexer::Lexer;
use crate::parser::Parser;

fn parse_program(src: &'static str) -> &'static Program<'static> {
    let mut lexer = Lexer::new(src);
    let tokens = lexer.tokenize_with_locations();
    let parser = Box::leak(Box::new(Parser::new(tokens)));
    Box::leak(Box::new(parser.parse().expect("parse")))
}

fn mixed_require_nonempty_sig() -> FunctionSignature {
    FunctionSignature {
        name: "require_nonempty".to_string(),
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

#[test]
fn bare_pass_must_not_demote_path_dep_owned_emission_slot() {
    // Importer `require_nonempty(field, value)` has no callee body in this crate.
    // Defining metadata already recorded `value: String` (emit false). Bare-pass
    // must not rewrite that slot to `&str` / `[true, true]`.
    let caller = parse_program(
        r#"
fn check_nonempty(field: string, value: string) -> Result<string, string> {
    require_nonempty(field, value)
}
"#,
    );
    let mut registry = SignatureRegistry::new();
    let mixed = mixed_require_nonempty_sig();
    registry
        .signatures
        .insert("require_nonempty".to_string(), mixed.clone());
    registry
        .signatures
        .insert("validate_pkg::require_nonempty".to_string(), mixed);
    let empty = std::collections::HashSet::new();
    promote_callees_from_bare_pass_callers(&mut registry, &[caller], &empty);
    for key in ["require_nonempty", "validate_pkg::require_nonempty"] {
        let sig = registry.get_signature(key).expect(key);
        assert_eq!(
            sig.param_ownership,
            vec![OwnershipMode::Borrowed, OwnershipMode::Owned],
            "{key} must keep path-dep mixed formals"
        );
        assert_eq!(
            sig.emitted_rust_ref_params.as_deref(),
            Some(&[true, false][..]),
            "{key} must keep owned value emission"
        );
    }
}

#[test]
fn bare_pass_must_not_mut_borrow_path_dep_owned_custom_emission_slot() {
    // P3.619: importer `matches_cron(cron, …)` must not demote path-dep
    // `expr: CronExpr` (Owned + emit false) to MutBorrowed / `&mut CronExpr`.
    let caller = parse_program(
        r#"
struct CronExpr { n: int }
struct At { minute: int, hour: int, day: int, month: int, day_of_week: int }
fn check_schedule(expr: string, at: At) -> bool {
    match parse_cron(expr) {
        Ok(cron) => matches_cron(cron, at.minute, at.hour, at.day, at.month, at.day_of_week),
        Err(_) => false,
    }
}
"#,
    );
    let mut registry = SignatureRegistry::new();
    let matches = FunctionSignature {
        name: "matches_cron".into(),
        param_types: vec![
            Type::Custom("CronExpr".into()),
            Type::Int,
            Type::Int,
            Type::Int,
            Type::Int,
            Type::Int,
        ],
        formal_param_types: vec![
            Type::Custom("CronExpr".into()),
            Type::Int,
            Type::Int,
            Type::Int,
            Type::Int,
            Type::Int,
        ],
        param_ownership: vec![OwnershipMode::Owned; 6],
        return_type: Some(Type::Bool),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![false; 6]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    };
    registry
        .signatures
        .insert("matches_cron".into(), matches.clone());
    registry
        .signatures
        .insert("wj_cron::matches_cron".into(), matches);
    registry.signatures.insert(
        "parse_cron".into(),
        FunctionSignature {
            name: "parse_cron".into(),
            param_types: vec![Type::String],
            formal_param_types: vec![Type::String],
            param_ownership: vec![OwnershipMode::Owned],
            return_type: Some(Type::Result(
                Box::new(Type::Custom("CronExpr".into())),
                Box::new(Type::String),
            )),
            return_ownership: OwnershipMode::Owned,
            has_self_receiver: false,
            is_extern: false,
            emitted_rust_ref_params: Some(vec![false]),
            string_ref_string_formal_params: None,
            field_extract_params: None,
            forwarding_borrow_params: None,
        },
    );
    let empty = std::collections::HashSet::new();
    promote_callees_from_bare_pass_callers(&mut registry, &[caller], &empty);
    for key in ["matches_cron", "wj_cron::matches_cron"] {
        let sig = registry.get_signature(key).expect(key);
        assert_eq!(
            sig.param_ownership.first().copied(),
            Some(OwnershipMode::Owned),
            "{key} must keep path-dep Owned CronExpr; got {:?}",
            sig.param_ownership.first()
        );
        assert!(
            !matches!(sig.param_types.first(), Some(Type::MutableReference(_))),
            "{key} must not wrap CronExpr as MutableReference"
        );
    }
}

fn owned_custom_sig(name: &str, ty: &str) -> FunctionSignature {
    FunctionSignature {
        name: name.to_string(),
        param_types: vec![Type::Custom(ty.into())],
        formal_param_types: vec![Type::Custom(ty.into())],
        param_ownership: vec![OwnershipMode::Owned],
        return_type: Some(Type::Int),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: None,
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    }
}

#[test]
fn bare_pass_restores_owned_string_stored_in_struct_literal() {
    let wire = parse_program(
        r#"
struct Prep { pub name: string, pub sql: string }
struct Session { pub n: int, pub prepared: Vec<Prep> }
fn pg_wire_parse(session: Session, name: string, sql: string) -> Session {
    let mut out = session
    out.prepared.push(Prep { name: name, sql: sql })
    out
}
"#,
    );
    let serve = parse_program(
        r#"
struct Session { pub n: int }
fn pg_wire_serve_on_simple_query(session: Session, sql: string) -> Session {
    pg_wire_parse(session, "", sql)
}
"#,
    );
    let mut registry = SignatureRegistry::new();
    registry.signatures.insert(
        "pg_wire_parse".to_string(),
        FunctionSignature {
            name: "pg_wire_parse".to_string(),
            param_types: vec![Type::Custom("Session".into()), Type::String, Type::String],
            formal_param_types: vec![Type::Custom("Session".into()), Type::String, Type::String],
            param_ownership: vec![OwnershipMode::Owned; 3],
            return_type: Some(Type::Custom("Session".into())),
            return_ownership: OwnershipMode::Owned,
            has_self_receiver: false,
            is_extern: false,
            emitted_rust_ref_params: None,
            string_ref_string_formal_params: None,
            field_extract_params: None,
            forwarding_borrow_params: None,
        },
    );
    registry.signatures.insert(
        "pg_wire_serve_on_simple_query".to_string(),
        FunctionSignature {
            name: "pg_wire_serve_on_simple_query".to_string(),
            param_types: vec![Type::Custom("Session".into()), Type::String],
            formal_param_types: vec![Type::Custom("Session".into()), Type::String],
            param_ownership: vec![OwnershipMode::Owned; 2],
            return_type: Some(Type::Custom("Session".into())),
            return_ownership: OwnershipMode::Owned,
            has_self_receiver: false,
            is_extern: false,
            emitted_rust_ref_params: None,
            string_ref_string_formal_params: None,
            field_extract_params: None,
            forwarding_borrow_params: None,
        },
    );
    let programs = vec![wire, serve];
    promote_callees_from_bare_pass_callers(
        &mut registry,
        &programs,
        &std::collections::HashSet::new(),
    );
    let sig = registry.signatures.get("pg_wire_parse").unwrap();
    assert_eq!(
        sig.param_ownership[2],
        OwnershipMode::Owned,
        "sql stored in Prep must restore owned String, got {:?}",
        sig.param_ownership
    );
}

#[test]
fn bare_pass_skips_match_scrutinee_owned_forwarder() {
    // strengthened: emit_sql(ast) { match bind_ast(ast) { … } }
    let caller = parse_program(
        r#"
struct SqlAst { table: string }
fn parse_then_emit(ast: SqlAst) -> bool {
    let _ = emit_sql(ast)
    true
}
"#,
    );
    let callee = parse_program(
        r#"
struct SqlAst { table: string }
struct SqlResolved { table: string }
struct SqlEmit { table: string }
fn bind_ast(ast: SqlAst) -> Option<SqlResolved> {
    Some(SqlResolved { table: ast.table })
}
fn emit_sql(ast: SqlAst) -> Option<SqlEmit> {
    match bind_ast(ast) {
        Some(resolved) => Some(SqlEmit { table: resolved.table }),
        None => None,
    }
}
"#,
    );
    let mut registry = SignatureRegistry::new();
    registry.signatures.insert(
        "emit_sql".to_string(),
        owned_custom_sig("emit_sql", "SqlAst"),
    );
    registry.signatures.insert(
        "bind_ast".to_string(),
        owned_custom_sig("bind_ast", "SqlAst"),
    );
    let programs = vec![caller, callee];
    let copy_types = std::collections::HashSet::new();
    promote_callees_from_bare_pass_callers(&mut registry, &programs, &copy_types);
    let emit = registry.signatures.get("emit_sql").unwrap();
    assert_eq!(
        emit.param_ownership[0],
        OwnershipMode::Owned,
        "match-scrutinee forwarder must stay owned, got {:?}",
        emit.param_ownership
    );
}

#[test]
fn bare_pass_skips_option_struct_literal_field_forward_custom() {
    // class: `emit_sql(ast) { Some(SqlEmit { table: ast.table }) }`
    let caller = parse_program(
        r#"
struct SqlAst { table: string }
struct SqlEmit { table: string }
fn parse_then_emit(sql: string) -> bool {
    let ast = match parse_ast(sql) {
        Some(a) => a,
        None => { return false }
    }
    let _ = emit_sql(ast)
    true
}
fn parse_ast(sql: string) -> Option<SqlAst> {
    Some(SqlAst { table: sql })
}
"#,
    );
    let callee = parse_program(
        r#"
struct SqlAst { table: string }
struct SqlEmit { table: string }
fn emit_sql(ast: SqlAst) -> Option<SqlEmit> {
    Some(SqlEmit { table: ast.table })
}
"#,
    );
    let mut registry = SignatureRegistry::new();
    registry.signatures.insert(
        "emit_sql".to_string(),
        owned_custom_sig("emit_sql", "SqlAst"),
    );
    let programs = vec![caller, callee];
    let copy_types = std::collections::HashSet::new();
    promote_callees_from_bare_pass_callers(&mut registry, &programs, &copy_types);
    let sig = registry.signatures.get("emit_sql").unwrap();
    assert_eq!(
        sig.param_ownership[0],
        OwnershipMode::Owned,
        "Option+struct-literal field forward must stay owned, got {:?}",
        sig.param_ownership
    );
}

#[test]
fn bare_pass_does_not_demote_copy_char_formal() {
    let caller = parse_program(
        r#"
fn parse(text: string) -> Option<int> {
    for ch in strings.chars(text) {
        let _ = char_to_digit(ch)
    }
    None
}
"#,
    );
    let callee = parse_program(
        r#"
fn char_to_digit(ch: char) -> Option<int> {
    if ch == '0' { return Some(0) }
    None
}
"#,
    );
    let mut registry = SignatureRegistry::new();
    registry.signatures.insert(
        "char_to_digit".to_string(),
        FunctionSignature {
            name: "char_to_digit".into(),
            param_types: vec![Type::Custom("char".into())],
            formal_param_types: vec![Type::Custom("char".into())],
            param_ownership: vec![OwnershipMode::Owned],
            return_type: Some(Type::Option(Box::new(Type::Int))),
            return_ownership: OwnershipMode::Owned,
            has_self_receiver: false,
            is_extern: false,
            emitted_rust_ref_params: None,
            string_ref_string_formal_params: None,
            field_extract_params: None,
            forwarding_borrow_params: None,
        },
    );
    let programs = vec![caller, callee];
    let copy_types = std::collections::HashSet::new();
    promote_callees_from_bare_pass_callers(&mut registry, &programs, &copy_types);
    let sig = registry.signatures.get("char_to_digit").unwrap();
    assert_eq!(
        sig.param_ownership[0],
        OwnershipMode::Owned,
        "char formal must stay owned, got {:?}",
        sig.param_ownership
    );
}

#[test]
fn bare_pass_keeps_owned_vec_forwarded_into_owned_extern_ffi() {
    // `return_f64(buf) { return_f64_ffi(buf) }` must not demote
    // to `&Vec` while FFI still takes owned `Vec`.
    let wrapper = parse_program(
        r#"
extern fn return_f64_ffi(buf: Vec<f64>)
pub fn return_f64(buf: Vec<f64>) {
    return_f64_ffi(buf)
}
"#,
    );
    let caller = parse_program(
        r#"
fn consume(scores: Vec<f64>) {
    return_f64(scores)
}
"#,
    );
    let mut registry = SignatureRegistry::new();
    let vec_f64 = Type::Vec(Box::new(Type::Float));
    // Intentionally omit FFI from registry — product multipass may not have
    // completed extern stubs when bare-pass runs; AST fallback must still keep owned.
    registry.signatures.insert(
        "return_f64".to_string(),
        FunctionSignature {
            name: "return_f64".into(),
            param_types: vec![vec_f64.clone()],
            formal_param_types: vec![vec_f64],
            param_ownership: vec![OwnershipMode::Owned],
            return_type: None,
            return_ownership: OwnershipMode::Owned,
            has_self_receiver: false,
            is_extern: false,
            emitted_rust_ref_params: None,
            string_ref_string_formal_params: None,
            field_extract_params: None,
            forwarding_borrow_params: None,
        },
    );
    let programs = vec![wrapper, caller];
    promote_callees_from_bare_pass_callers(
        &mut registry,
        &programs,
        &std::collections::HashSet::new(),
    );
    let sig = registry.signatures.get("return_f64").unwrap();
    assert_eq!(
        sig.param_ownership[0],
        OwnershipMode::Owned,
        "FFI-forwarding Vec formal must stay owned (AST fallback), got {:?}",
        sig.param_ownership
    );
    assert!(
        !matches!(sig.param_types.first(), Some(Type::Reference(_))),
        "FFI-forwarding Vec formal type must stay owned Vec, got {:?}",
        sig.param_types
    );
}

#[test]
fn bare_pass_skips_store_consumed_via_let_mut_rebind() {
    // `put_version(store) { let mut out = store; …; out }` must stay owned.
    // Call sites use assignment `store = put_version(store, …)` (was invisible to hint walk).
    let program = parse_program(
        r#"
struct Store { n: int }
fn seed() -> int {
    let mut store = Store { n: 0 }
    store = put_version(store)
    store.n
}
fn put_version(store: Store) -> Store {
    let mut out = store
    out.n = out.n + 1
    out
}
"#,
    );
    let mut registry = SignatureRegistry::new();
    registry.signatures.insert(
        "put_version".to_string(),
        owned_custom_sig("put_version", "Store"),
    );
    let programs = vec![program];
    let copy_types = std::collections::HashSet::new();
    promote_callees_from_bare_pass_callers(&mut registry, &programs, &copy_types);
    let sig = registry.signatures.get("put_version").unwrap();
    assert_eq!(
        sig.param_ownership[0],
        OwnershipMode::Owned,
        "consume-via-let-mut-rebind Store must stay owned, got {:?}",
        sig.param_ownership
    );
    assert!(
        !matches!(sig.param_types[0], Type::MutableReference(_)),
        "param type must not wrap MutableReference, got {:?}",
        sig.param_types[0]
    );
}

#[test]
fn bare_pass_skips_custom_field_call_arg_move_p3583() {
    let types = parse_program(
        r#"
pub struct WalSegment {
    pub bytes: Vec<u8>,
}
"#,
    );
    let engine = parse_program(
        r#"
use crate::wal::types::WalSegment
pub fn decode_records(bytes: Vec<u8>) -> int {
    bytes.len() as int
}
pub fn replay(seg: WalSegment) -> int {
    decode_records(seg.bytes)
}
"#,
    );
    let mut registry = SignatureRegistry::new();
    registry.signatures.insert(
        "decode_records".to_string(),
        FunctionSignature {
            name: "decode_records".to_string(),
            param_types: vec![Type::Vec(Box::new(Type::Custom("u8".into())))],
            formal_param_types: vec![Type::Vec(Box::new(Type::Custom("u8".into())))],
            param_ownership: vec![OwnershipMode::Owned],
            return_type: Some(Type::Int),
            return_ownership: OwnershipMode::Owned,
            has_self_receiver: false,
            is_extern: false,
            emitted_rust_ref_params: None,
            string_ref_string_formal_params: None,
            field_extract_params: None,
            forwarding_borrow_params: None,
        },
    );
    registry.signatures.insert(
        "replay".to_string(),
        owned_custom_sig("replay", "WalSegment"),
    );
    let programs = vec![types, engine];
    let copy_types = std::collections::HashSet::new();
    promote_callees_from_bare_pass_callers(&mut registry, &programs, &copy_types);
    let replay = registry.signatures.get("replay").unwrap();
    assert_eq!(
        replay.param_ownership[0],
        OwnershipMode::Owned,
        "P3.583: decode_records(seg.bytes) must keep owned WalSegment; got {:?}",
        replay.param_ownership
    );
}

#[test]
fn bare_pass_skips_custom_field_return_move_p3582() {
    let types = parse_program(
        r#"
pub struct DenseCsr {
    pub neighbors: Vec<int>,
}
"#,
    );
    let engine = parse_program(
        r#"
use crate::graph::types::DenseCsr
pub fn consume_neighbors(csr: DenseCsr) -> Vec<int> {
    csr.neighbors
}
pub fn run_dense(csr: DenseCsr) -> Vec<int> {
    consume_neighbors(csr)
}
"#,
    );
    let mut registry = SignatureRegistry::new();
    registry.signatures.insert(
        "consume_neighbors".to_string(),
        owned_custom_sig("consume_neighbors", "DenseCsr"),
    );
    registry.signatures.insert(
        "run_dense".to_string(),
        owned_custom_sig("run_dense", "DenseCsr"),
    );
    let programs = vec![types, engine];
    let copy_types = std::collections::HashSet::new();
    promote_callees_from_bare_pass_callers(&mut registry, &programs, &copy_types);
    let consume = registry.signatures.get("consume_neighbors").unwrap();
    assert_eq!(
        consume.param_ownership[0],
        OwnershipMode::Owned,
        "P3.582: returning csr.neighbors must keep owned DenseCsr; got {:?}",
        consume.param_ownership
    );
    let run = registry.signatures.get("run_dense").unwrap();
    assert_eq!(
        run.param_ownership[0],
        OwnershipMode::Owned,
        "P3.582: wrapper into owned consume must stay owned; got {:?}",
        run.param_ownership
    );
}

#[test]
fn bare_pass_skips_http_reply_field_forward_helper() {
    let program = parse_program(
        r#"
struct HttpReply { status: u16, body: string }
fn dispatch(reply: HttpReply) -> int {
    to_response(reply)
}
fn to_response(reply: HttpReply) -> int {
    let resp = base_response(reply.status, reply.body)
    resp
}
fn base_response(status: u16, body: string) -> int {
    status
}
"#,
    );
    let mut registry = SignatureRegistry::new();
    registry.signatures.insert(
        "to_response".to_string(),
        owned_custom_sig("to_response", "HttpReply"),
    );
    let programs = vec![program];
    let copy_types = std::collections::HashSet::new();
    promote_callees_from_bare_pass_callers(&mut registry, &programs, &copy_types);
    let sig = registry.signatures.get("to_response").unwrap();
    assert_eq!(
        sig.param_ownership[0],
        OwnershipMode::Owned,
        "field-forward HttpReply helper must stay owned, got {:?}",
        sig.param_ownership
    );
}

#[test]
fn bare_pass_skips_pub_vec_u8_owned_api() {
    let wire = parse_program(
        r#"
pub fn decode_startup(buf: Vec<u8>) -> int {
    buf.len() as int
}
"#,
    );
    let serve = parse_program(
        r#"
use crate::wire::decode_startup
fn buf_len(buf: Vec<u8>) -> int {
    buf.len() as int
}
pub fn on_startup(buf: Vec<u8>) -> int {
    let _n = buf_len(buf)
    decode_startup(buf)
}
"#,
    );
    let mut registry = SignatureRegistry::new();
    registry.signatures.insert(
        "decode_startup".to_string(),
        owned_custom_sig("decode_startup", "Vec<u8>"),
    );
    let programs = vec![serve, wire];
    let copy_types = std::collections::HashSet::new();
    promote_callees_from_bare_pass_callers(&mut registry, &programs, &copy_types);
    let sig = registry.signatures.get("decode_startup").unwrap();
    assert_eq!(
        sig.param_ownership[0],
        OwnershipMode::Owned,
        "pub Vec<u8> decode_startup must skip bare-pass demotion, got {:?}",
        sig.param_ownership
    );
}

#[test]
fn callee_registry_keys_scales_with_method_index_not_registry_size() {
    use std::time::{Duration, Instant};

    let caller = parse_program(
        r#"
struct Row { n: int }
fn go(row: Row) -> int {
    col_string(row, "x")
}
"#,
    );
    let callee = parse_program(
        r#"
struct Row { n: int }
pub fn col_string(row: Row, name: string) -> (Row, string) {
    (row, name)
}
"#,
    );

    let mut registry = SignatureRegistry::new();
    registry.add_function(
        "col_string".to_string(),
        owned_custom_sig("col_string", "Row"),
    );
    for i in 0..50_000 {
        let key = format!("noise::module_{i}::unrelated_fn");
        registry.add_function(key, owned_custom_sig("unrelated_fn", "Row"));
    }

    let programs = vec![caller, callee];
    let copy_types = std::collections::HashSet::new();
    let start = Instant::now();
    promote_callees_from_bare_pass_callers(&mut registry, &programs, &copy_types);
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_secs(5),
        "bare-pass promote must use indexed callee lookup (took {:?} with 50k noise keys)",
        elapsed
    );

    let resolved = callee_registry_keys("col_string", &registry);
    assert!(
        resolved.iter().any(|k| k == "col_string"),
        "expected indexed lookup to find col_string, got {resolved:?}"
    );
}

fn parse_program_owned(src: String) -> &'static Program<'static> {
    let src = Box::leak(src.into_boxed_str());
    let mut lexer = Lexer::new(src);
    let tokens = lexer.tokenize_with_locations();
    let parser = Box::leak(Box::new(Parser::new(tokens)));
    Box::leak(Box::new(parser.parse().expect("parse")))
}

fn borrowed_vec_u8_sig(name: &str, emitted_ref: bool) -> FunctionSignature {
    FunctionSignature {
        name: name.to_string(),
        param_types: vec![Type::Vec(Box::new(Type::Custom("u8".into())))],
        formal_param_types: vec![Type::Vec(Box::new(Type::Custom("u8".into())))],
        param_ownership: vec![OwnershipMode::Borrowed],
        return_type: Some(Type::Int),
        return_ownership: OwnershipMode::Owned,
        has_self_receiver: false,
        is_extern: false,
        emitted_rust_ref_params: Some(vec![emitted_ref]),
        string_ref_string_formal_params: None,
        field_extract_params: None,
        forwarding_borrow_params: None,
    }
}

/// P3.585: pub-owned restore must not rescan all program bodies per registry slot.
#[test]
fn restore_pub_owned_scales_with_program_lookup_index() {
    use std::time::{Duration, Instant};

    let mut programs = Vec::new();
    for i in 0..200 {
        programs.push(parse_program_owned(format!(
            r#"
pub fn noise_fn_{i}(buf: Vec<u8>) -> int {{
    buf.len()
}}
fn caller_{i}(buf: Vec<u8>) -> int {{
    let _ = noise_fn_{i}(buf)
    buf.len()
}}
"#
        )));
    }
    programs.push(parse_program(
        r#"
pub fn decode_startup(buf: Vec<u8>) -> int {
    buf.len()
}
pub fn buf_len(buf: Vec<u8>) -> int {
    buf.len()
}
fn on_startup(buf: Vec<u8>) -> int {
    let _ = buf_len(buf)
    decode_startup(buf)
}
"#,
    ));

    let mut registry = SignatureRegistry::new();
    for i in 0..200 {
        registry.add_function(
            format!("noise_fn_{i}"),
            borrowed_vec_u8_sig(&format!("noise_fn_{i}"), true),
        );
    }
    for name in ["decode_startup", "buf_len"] {
        registry.add_function(name.to_string(), borrowed_vec_u8_sig(name, false));
    }

    let refs: Vec<&Program> = programs.to_vec();
    let start = Instant::now();
    restore_pub_owned_non_copy_api_formals(&mut registry, &refs);
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_millis(500),
        "P3.585 restore_pub_owned must use ProgramLookup (took {elapsed:?} with 200 noise programs)"
    );
    assert!(
        matches!(
            registry
                .get_signature("decode_startup")
                .and_then(|s| s.param_ownership.first()),
            Some(OwnershipMode::Owned)
        ),
        "multi-bare probe should restore owned decode_startup"
    );
}

/// P3.622 follow-up: Custom-formal restore must use ProgramLookup O(1), not
/// rescan every program per registry×param (a large multi-crate project hang after trait-sig fix).
#[test]
fn restore_pub_owned_custom_formals_uses_program_lookup() {
    use std::time::{Duration, Instant};

    let mut programs = Vec::new();
    for i in 0..300 {
        programs.push(parse_program_owned(format!(
            r#"
struct Store{i} {{ n: int }}
pub fn load_store_{i}(store: Store{i}) -> Store{i} {{
    store
}}
fn caller_{i}(store: Store{i}) -> Store{i} {{
    load_store_{i}(store)
}}
"#
        )));
    }

    let mut registry = SignatureRegistry::new();
    for i in 0..300 {
        let name = format!("load_store_{i}");
        let ty = format!("Store{i}");
        let mut sig = owned_custom_sig(&name, &ty);
        sig.return_type = Some(Type::Custom(ty.clone()));
        // Simulate bare-pass demotion that restore must undo.
        sig.param_ownership[0] = OwnershipMode::Borrowed;
        registry.add_function(name, sig);
    }

    let refs: Vec<&Program> = programs.to_vec();
    let start = Instant::now();
    restore_pub_owned_non_copy_api_formals(&mut registry, &refs);
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_millis(800),
        "P3.622 custom-formal restore must use ProgramLookup (took {elapsed:?} with 300 programs)"
    );
    assert!(
        matches!(
            registry
                .get_signature("load_store_0")
                .and_then(|s| s.param_ownership.first()),
            Some(OwnershipMode::Owned)
        ),
        "pub owned Custom formal must restore to Owned"
    );
}

#[test]
fn bare_pass_skips_row_col_chain_tuple_return_helper() {
    let domain = parse_program(
        r#"
struct Row { leftover: string }
pub fn col_string(row: Row, name: string) -> (Row, string) {
    (row, name)
}
"#,
    );
    let adapter = parse_program(
        r#"
use crate::row::{Row, col_string}
pub fn parse_payment(row: Row) -> string {
    let (row, id) = col_string(row, "id")
    let _ = row
    id
}
"#,
    );
    let mut registry = SignatureRegistry::new();
    registry.signatures.insert(
        "col_string".to_string(),
        owned_custom_sig("col_string", "Row"),
    );
    let programs = vec![adapter, domain];
    let copy_types = std::collections::HashSet::new();
    promote_callees_from_bare_pass_callers(&mut registry, &programs, &copy_types);
    let sig = registry.signatures.get("col_string").unwrap();
    assert_eq!(
        sig.param_ownership[0],
        OwnershipMode::Owned,
        "tuple-return Row chain helper must stay owned, got {:?}",
        sig.param_ownership
    );
}
