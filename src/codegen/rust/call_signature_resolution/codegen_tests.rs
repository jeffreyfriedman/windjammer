use super::*;
use crate::analyzer::{OwnershipMode, SignatureRegistry};

#[test]
fn self_static_method_call_emits_borrow_not_to_string() {
    use crate::analyzer::Analyzer;
    use crate::codegen::rust::CodeGenerator;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::CompilationTarget;

    let source = r#"
impl BuildFingerprint {
    pub fn generate(source_dir: string) -> BuildFingerprint {
        let files = Self::collect_wj_files(source_dir)
        let hash = Self::hash_files(files)
        BuildFingerprint { source_hash: hash, build_timestamp: 0, source_files: files }
    }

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
    let (analyzed, registry, _) = analyzer.analyze_program(&program).expect("analyze");
    let mut codegen = CodeGenerator::new(registry, CompilationTarget::Rust);
    let rs = codegen.generate_program(&program, &analyzed);

    assert!(
        rs.contains("Self::collect_wj_files(source_dir)")
            || rs.contains("Self::collect_wj_files(&source_dir)"),
        "borrowed string static arg must not to_string. Got:\n{rs}"
    );
    assert!(
        rs.contains("Self::hash_files(&files)") || rs.contains("Self::hash_files(files.as_ref())"),
        "borrowed Vec param must use reference. Got:\n{rs}"
    );
    assert!(
        !rs.contains("hash_files(files.clone())"),
        "must not clone Vec for borrowed param. Got:\n{rs}"
    );
}

#[test]
fn library_preconverged_pass_keeps_borrowed_static_method_params() {
    use crate::analyzer::Analyzer;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use std::sync::Arc;

    let source = r#"
impl BuildFingerprint {
    fn collect_wj_files(dir: string) -> Vec<string> {
        Vec::new()
    }
}
"#;
    let mut lexer = Lexer::new(source);
    let tokens = lexer.tokenize_with_locations();
    let mut parser = Parser::new(tokens);
    let program = parser.parse().expect("parse");
    let global = Arc::new(SignatureRegistry::new());
    let mut analyzer = Analyzer::new();
    analyzer.ownership_preconverged = true;
    let (_, registry, _) = analyzer
        .analyze_program_with_global_arc(&program, &global)
        .expect("analyze");

    let sig = registry
        .get_signature("BuildFingerprint::collect_wj_files")
        .expect("sig");
    assert_eq!(
        effective_param_ownership(sig, 0),
        OwnershipMode::Borrowed,
        "preconverged library pass must still expose borrowed string params; types={:?} ownership={:?}",
        sig.param_types,
        sig.param_ownership
    );
}

#[test]
fn draw_text_borrows_owned_string_local() {
    use crate::analyzer::Analyzer;
    use crate::codegen::rust::CodeGenerator;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::CompilationTarget;

    let source = r#"
struct Renderer {}
impl Renderer {
    fn draw_text(self, text: string) {
        println("{}", text)
    }
}
fn main() {
    let renderer = Renderer{}
    let message = "Hello".to_string()
    renderer.draw_text(message)
}
"#;
    let mut lexer = Lexer::new(source);
    let tokens = lexer.tokenize_with_locations();
    let mut parser = Parser::new(tokens);
    let program = parser.parse().expect("parse");
    // Empty `Type{}` must parse as StructLiteral (not Identifier + empty Block).
    let renderer_let = program.items.iter().find_map(|item| {
        if let crate::parser::Item::Function { decl, .. } = item {
            if decl.name == "main" {
                return decl.body.first();
            }
        }
        None
    });
    assert!(
        matches!(
            renderer_let,
            Some(crate::parser::Statement::Let {
                value: crate::parser::Expression::StructLiteral { name, fields, .. },
                ..
            }) if name == "Renderer" && fields.is_empty()
        ),
        "Renderer{{}} must be StructLiteral, got {renderer_let:?}"
    );
    let mut analyzer = Analyzer::new();
    let (analyzed, registry, _) = analyzer.analyze_program(&program).expect("analyze");
    let mut codegen = CodeGenerator::new(registry, CompilationTarget::Rust);
    let rs = codegen.generate_program(&program, &analyzed);
    assert!(
        rs.contains("draw_text(&message)"),
        "owned String local → &str formal must borrow. Got:\n{rs}"
    );
}

#[test]
fn cross_file_walls_borrow_via_layered_registry() {
    use crate::analyzer::{Analyzer, OwnershipMode};
    use crate::codegen::rust::CodeGenerator;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::CompilationTarget;
    use std::sync::Arc;

    let file_a = r#"
struct AABB { min_x: f32, max_x: f32 }
fn check_collisions(walls: Vec<AABB>) -> bool {
    let mut i = 0
    while i < walls.len() {
        if walls[i].min_x > 0.0 { return true }
        i = i + 1
    }
    false
}
"#;
    let mut lexer_a = Lexer::new(file_a);
    let tokens_a = lexer_a.tokenize_with_locations();
    let mut parser_a = Parser::new(tokens_a);
    let program_a = parser_a.parse().unwrap();
    let mut analyzer_a = Analyzer::new();
    let (_, registry_a, _) = analyzer_a.analyze_program(&program_a).unwrap();
    assert_eq!(
        registry_a
            .get_signature("check_collisions")
            .unwrap()
            .param_ownership[0],
        OwnershipMode::Borrowed
    );

    let file_b = r#"
struct AABB { min_x: f32, max_x: f32 }
fn get_walls() -> Vec<AABB> { Vec::new() }
fn game_update() {
    let walls = get_walls()
    let result = check_collisions(walls)
}
"#;
    let mut lexer_b = Lexer::new(file_b);
    let tokens_b = lexer_b.tokenize_with_locations();
    let mut parser_b = Parser::new(tokens_b);
    let program_b = parser_b.parse().unwrap();
    let mut analyzer_b = Analyzer::new();
    let (analyzed, registry, _) = analyzer_b
        .analyze_program_with_global_signatures(&program_b, &registry_a)
        .unwrap();
    let found = registry
        .get_signature("check_collisions")
        .cloned()
        .expect("sig");
    assert!(crate::ir::signature_bridge::call_site_expects_shared_borrow(&found, 0));
    let mut codegen = CodeGenerator::new_for_module(registry, CompilationTarget::Rust);
    codegen.set_global_signature_registry(Arc::new(registry_a));
    let rs = codegen.generate_program(&program_b, &analyzed);
    assert!(
        rs.contains("check_collisions(&walls)"),
        "expected &walls. Got:\n{rs}"
    );
}

#[test]
fn cross_file_dense_csr_borrow_via_layered_registry() {
    use crate::analyzer::{Analyzer, OwnershipMode};
    use crate::codegen::rust::CodeGenerator;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::CompilationTarget;
    use std::sync::Arc;

    let file_a = r#"
pub struct DenseCsr {
    out_offsets: Vec<u32>,
}
pub fn graph_bfs_run_dense(csr: DenseCsr, source: i64) -> i64 {
    (csr.out_offsets.len() as i64) + source
}
"#;
    let mut lexer_a = Lexer::new(file_a);
    let tokens_a = lexer_a.tokenize_with_locations();
    let mut parser_a = Parser::new(tokens_a);
    let program_a = parser_a.parse().unwrap();
    let mut analyzer_a = Analyzer::new();
    let (_, registry_a, _) = analyzer_a.analyze_program(&program_a).unwrap();
    assert_eq!(
        registry_a
            .get_signature("graph_bfs_run_dense")
            .unwrap()
            .param_ownership[0],
        OwnershipMode::Borrowed
    );
    assert!(
        crate::ir::signature_bridge::call_site_expects_shared_borrow(
            registry_a.get_signature("graph_bfs_run_dense").unwrap(),
            0
        )
    );

    let file_b = r#"
pub struct DenseCsr {
    out_offsets: Vec<u32>,
}
pub fn make_csr() -> DenseCsr {
    DenseCsr { out_offsets: Vec::new() }
}
pub fn run_bfs(source: i64) -> i64 {
    let csr = make_csr()
    graph_bfs_run_dense(csr, source)
}
"#;
    let mut lexer_b = Lexer::new(file_b);
    let tokens_b = lexer_b.tokenize_with_locations();
    let mut parser_b = Parser::new(tokens_b);
    let program_b = parser_b.parse().unwrap();
    let mut analyzer_b = Analyzer::new();
    let (analyzed, registry, _) = analyzer_b
        .analyze_program_with_global_signatures(&program_b, &registry_a)
        .unwrap();
    let found = registry
        .get_signature("graph_bfs_run_dense")
        .cloned()
        .expect("sig");
    assert!(
        crate::ir::signature_bridge::call_site_expects_shared_borrow(&found, 0),
        "merged sig must expect shared borrow"
    );
    let mut codegen = CodeGenerator::new_for_module(registry, CompilationTarget::Rust);
    codegen.set_global_signature_registry(Arc::new(registry_a));
    let rs = codegen.generate_program(&program_b, &analyzed);
    assert!(
        rs.contains("graph_bfs_run_dense(&csr"),
        "expected &csr. Got:\n{rs}"
    );
    assert!(
        !rs.contains("graph_bfs_run_dense(csr.clone()"),
        "must not clone into &DenseCsr. Got:\n{rs}"
    );
}

#[test]
fn trait_impl_copy_camera_stays_owned() {
    use crate::analyzer::Analyzer;
    use crate::codegen::rust::CodeGenerator;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::CompilationTarget;

    let source = r#"
struct CameraData {
    fov: f32
    near: f32
    far: f32
}
trait RenderPort {
    fn set_camera(camera: CameraData)
}
struct VoxelRenderer {
    active: bool
}
impl RenderPort for VoxelRenderer {
    fn set_camera(camera: CameraData) {
        self.active = true
    }
}
struct Editor {
    renderer: VoxelRenderer
}
impl Editor {
    pub fn update_camera(self) {
        let camera = CameraData { fov: 60.0, near: 0.1, far: 100.0 }
        self.renderer.set_camera(camera)
    }
}
"#;
    let mut lexer = Lexer::new(source);
    let tokens = lexer.tokenize_with_locations();
    let mut parser = Parser::new(tokens);
    let program = parser.parse().expect("parse");
    let mut analyzer = Analyzer::new();
    let (analyzed, registry, _) = analyzer.analyze_program(&program).expect("analyze");
    let mut codegen = CodeGenerator::new(registry, CompilationTarget::Rust);
    let rs = codegen.generate_program(&program, &analyzed);
    assert!(
        !rs.contains("_camera: &mut CameraData") && !rs.contains("camera: &mut CameraData"),
        "CameraData must stay owned in trait impl. Got:\\n{rs}"
    );
    assert!(
        rs.contains("set_camera(camera)") && !rs.contains("set_camera(&mut camera)"),
        "call site must pass by value. Got:\\n{rs}"
    );
}

#[test]
fn subprocess_spawn_codegen_auto_borrows_vec_args() {
    use crate::analyzer::Analyzer;
    use crate::codegen::rust::CodeGenerator;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::CompilationTarget;

    let source = r#"
    use std::subprocess

    fn test_echo() {
        let args = vec!["hello".to_string()]
        subprocess::spawn("echo", args)
    }
    "#;
    let mut lexer = Lexer::new(source);
    let tokens = lexer.tokenize_with_locations();
    let mut parser = Parser::new(tokens);
    let program = parser.parse().expect("parse");
    let mut analyzer = Analyzer::new();
    let (analyzed, registry, _) = analyzer.analyze_program(&program).expect("analyze");
    let resolved =
        crate::codegen::rust::stdlib_method_traits::runtime_std_param_needs_auto_borrow_resolved(
            &registry,
            "subprocess::spawn",
            registry.get_signature("subprocess::spawn"),
            1,
        );
    assert!(resolved, "registry should require borrow for spawn args");
    let mut generator = CodeGenerator::new_for_module(registry.clone(), CompilationTarget::Rust);
    assert!(
        generator.ir_cutover.call_sites,
        "call_sites cutover must be on"
    );
    let spawn_call = program
        .items
        .iter()
        .find_map(|item| {
            if let crate::parser::Item::Function { decl, .. } = item {
                decl.body.iter().find_map(|stmt| {
                    if let crate::parser::Statement::Expression { expr, .. } = stmt {
                        if let crate::parser::Expression::Call { arguments, .. } = expr {
                            return arguments.get(1).map(|(_, a)| *a);
                        }
                    }
                    None
                })
            } else {
                None
            }
        })
        .expect("spawn call arg");
    let finished = generator.finish_runtime_std_call_arg(
        "subprocess::spawn",
        1,
        spawn_call,
        "args".to_string(),
        registry.get_signature("subprocess::spawn"),
        None,
    );
    assert_eq!(
        finished, "&args",
        "finish_runtime_std_call_arg should borrow"
    );
    let ir_coerced = generator.apply_ir_call_site_coercion(
        &registry,
        "subprocess::spawn",
        1,
        spawn_call,
        "args",
        None,
        None,
        Some(2),
    );
    assert_eq!(
        ir_coerced.as_deref(),
        Some("&args"),
        "IR call-site coercion should auto-borrow Vec arg"
    );
    let output = generator.generate_program(&program, &analyzed);
    assert!(
        output.contains("subprocess::spawn(\"echo\", &args)"),
        "expected runtime auto-borrow for Vec args, got:\n{output}"
    );
}

#[test]
fn thread_spawn_must_not_borrow_closure_at_ir_or_emit() {
    use crate::analyzer::Analyzer;
    use crate::codegen::rust::CodeGenerator;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::CompilationTarget;

    let source = r#"
use std::sync::mpsc

pub fn parallel_add(a: int, b: int) -> PendingInt {
    let pair = mpsc::channel()
    let tx = pair.0
    let rx = pair.1
    std::thread::spawn(|| {
        match tx.send(a + b) {
            Ok(_) => {}
            Err(_) => {}
        }
    })
    PendingInt { rx: rx }
}

pub struct PendingInt {
    rx: mpsc::Receiver<int>,
}
"#;
    let mut lexer = Lexer::new(source);
    let tokens = lexer.tokenize_with_locations();
    let mut parser = Parser::new(tokens);
    let program = parser.parse().expect("parse");
    let mut analyzer = Analyzer::new();
    let (analyzed, registry, _) = analyzer.analyze_program(&program).expect("analyze");
    let mut generator = CodeGenerator::new_for_module(registry.clone(), CompilationTarget::Rust);
    let output = generator.generate_program(&program, &analyzed);
    assert!(
        !output.contains("spawn(&(") && !output.contains("spawn(&move"),
        "thread::spawn must take closure by value:\n{output}"
    );
}

#[test]
fn json_get_codegen_auto_borrows_owned_value() {
    use crate::analyzer::Analyzer;
    use crate::codegen::rust::CodeGenerator;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::CompilationTarget;

    let source = r#"
use std::json

pub fn parse_field(line: string) -> string {
    match json::parse(line) {
        Ok(v) => {
            if let Some(f) = json::get(v, "field") {
                return ""
            }
            return ""
        }
        Err(_) => return ""
    }
}
"#;
    let mut lexer = Lexer::new(source);
    let tokens = lexer.tokenize_with_locations();
    let mut parser = Parser::new(tokens);
    let program = parser.parse().expect("parse");
    let mut analyzer = Analyzer::new();
    let (analyzed, registry, _) = analyzer.analyze_program(&program).expect("analyze");
    let mut generator = CodeGenerator::new_for_module(registry, CompilationTarget::Rust);
    let output = generator.generate_program(&program, &analyzed);
    assert!(
        output.contains("json::get(&v,") || output.contains("json::get(& v,"),
        "expected json::get(&v, ...) got:\n{output}"
    );
}

#[test]
fn hashmap_insert_owned_key_no_redundant_clone() {
    use crate::analyzer::Analyzer;
    use crate::codegen::rust::CodeGenerator;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::CompilationTarget;

    let source = r#"
    use std::collections::HashMap

    pub fn test(mut map: HashMap<string, int>, key: string) -> bool {
        map.insert(key, 42);
        return map.contains_key("test")
    }
    "#;
    let mut lexer = Lexer::new(source);
    let tokens = lexer.tokenize_with_locations();
    let mut parser = Parser::new(tokens);
    let program = parser.parse().expect("parse");
    let mut analyzer = Analyzer::new();
    let (analyzed, registry, _) = analyzer.analyze_program(&program).expect("analyze");
    let mut generator = CodeGenerator::new_for_module(registry, CompilationTarget::Rust);
    let output = generator.generate_program(&program, &analyzed);
    assert!(
        (output.contains("map.insert(key, 42)")
            || output.contains("map.insert(key, 42_i32)")
            || output.contains("map.insert(key, 42_i64)")
            || output.contains("map.insert(key.to_string(), 42_i64)")
            || output.contains("map.insert(key.to_string(), 42_i32)"))
            && !output.contains("map.insert(&key")
            && !output.contains(".to_string().clone()"),
        "insert should not add redundant clone. Generated:\n{output}"
    );
}
