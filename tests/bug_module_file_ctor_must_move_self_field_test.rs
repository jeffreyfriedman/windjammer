#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "integration_tests",
    feature = "codegen_tests",
))]

//! `Type::new(self.scene)` in a method that writes `self`: an undeclared `self` is `&mut self` and
//! the field is copied (SELF-GETTER); an owned receiver would discard the write.
//!
//! Product:
//!   `CsgVoxelizer::new(self.scene.clone())` in rifter_quarter / cathedral / humanoid_demo
//! Distinct from (`encode(self.grid.clone())`), (wither reconstruct),
//! and (`Vec` `new` demote).

#[path = "common/integration_test_helpers.rs"]
mod integration_test_helpers;

use integration_test_helpers::MultiFileTest;

const SRC: &str = r#"
pub struct Scene {
    pub label: string,
}

pub struct Vox {
    pub scene: Scene,
}

impl Vox {
    pub fn new(scene: Scene) -> Vox {
        Vox { scene: scene }
    }
}

pub struct Demo {
    pub scene: Scene,
    pub grid: i32,
}

impl Demo {
    pub fn initialize(self) {
        let v = Vox::new(self.scene)
        self.grid = 1
    }
}
"#;

/// Product shape: MutBorrowed helpers before `Vox::new(self.scene)` must not
/// demote `initialize` to `&mut self` (which forces `.clone()`).
const SRC_WITH_HELPERS: &str = r#"
pub struct Scene {
    pub label: string,
}

impl Scene {
    pub fn touch(self) {
        // no-op
    }
}

pub struct Vox {
    pub scene: Scene,
}

impl Vox {
    pub fn new(scene: Scene) -> Vox {
        Vox { scene: scene }
    }
}

pub struct Demo {
    pub scene: Scene,
    pub grid: i32,
    pub ready: bool,
}

impl Demo {
    pub fn setup_materials(self) {
        self.ready = true
    }

    pub fn build_scene(self) {
        self.scene.touch()
    }

    pub fn initialize(self) {
        self.setup_materials()
        self.build_scene()
        let v = Vox::new(self.scene)
        self.grid = 1
        self.ready = true
    }
}
"#;

#[test]
fn module_file_ctor_must_move_self_field() {
    let mut test = MultiFileTest::new();
    test.add_file("lib.wj", SRC);
    let map = test.compile().expect("compile");
    let rs = map.get("lib.rs").expect("lib.rs");
    eprintln!("MultiFile lib.rs:\n{rs}");
    // SELF-GETTER (docs/design/ownership-receiver-and-unused-formal-assessment.md, Question A): `initialize` writes `self.grid` after the
    // move, so an undeclared `self` is `&mut self` and the field is copied; an owned
    // receiver would discard the write for every caller.
    assert!(
        rs.contains("pub fn initialize(&mut self)"),
        "initialize must be &mut self (SELF-GETTER):\n{rs}"
    );
    assert!(
        rs.contains("self.scene.clone()"),
        "constructor must copy self.scene:\n{rs}"
    );
    test.cargo_check().expect("cargo-check");
}

#[test]
fn module_file_ctor_after_mut_helpers_must_move_self_field() {
    let mut test = MultiFileTest::new();
    test.add_file("lib.wj", SRC_WITH_HELPERS);
    let map = test.compile().expect("helpers compile");
    let rs = map.get("lib.rs").expect("lib.rs");
    eprintln!("helpers MultiFile lib.rs:\n{rs}");
    // SELF-GETTER (docs/design/ownership-receiver-and-unused-formal-assessment.md, Question A): same flip as above; the method writes
    // `self` after the move, so it is `&mut self` with a field copy.
    assert!(
        rs.contains("pub fn initialize(&mut self)"),
        "initialize must be &mut self (SELF-GETTER):\n{rs}"
    );
    assert!(
        rs.contains("self.scene.clone()"),
        "helpers path must copy self.scene:\n{rs}"
    );
    assert!(
        !rs.contains("pub fn initialize(mut self)") && !rs.contains("pub fn initialize(self)"),
        "initialize must not infer owned self:\n{rs}"
    );
    test.cargo_check().expect("helpers cargo-check");
}
