#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "analyzer_tests",
))]

//! TDD: Float literal inference for struct field initializers
//!
//! Bug: `MyStruct { cost: 1.0 }` generates `1.0_f64` when field type is f32, causing E0308.
//! Goal: Infer float type from struct field definition when literal appears in field initializer.

// Basic case: Struct with f32 field, bare 1.0 literal → 1.0_f32

#[path = "common/test_utils.rs"]
mod test_utils;

#[test]
fn test_f32_field_bare_literal() {
    let source = r#"
pub struct MyStruct {
    pub cost: f32,
}

pub fn create() -> MyStruct {
    MyStruct { cost: 1.0 }
}
"#;

    let rust = test_utils::compile_single(source);
    assert!(
        rust.contains("cost: 1.0_f32") || rust.contains("cost: 1.0f32"),
        "Expected 1.0_f32 when field is f32. Got:\n{}",
        rust
    );
    assert!(
        !rust.contains("cost: 1.0_f64"),
        "Should NOT generate f64 when field is f32. Got:\n{}",
        rust
    );
}

/// Nested struct: Vec3 { x: 1.0, y: 2.0, z: 3.0 } → all f32
#[test]
fn test_nested_struct_vec3_all_f32() {
    let source = r#"
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

pub fn origin() -> Vec3 {
    Vec3 { x: 1.0, y: 2.0, z: 3.0 }
}
"#;

    let rust = test_utils::compile_single(source);
    for (lit, field) in [("1.0", "x"), ("2.0", "y"), ("3.0", "z")] {
        assert!(
            rust.contains(&format!("{}: {}_f32", field, lit))
                || rust.contains(&format!("{}: {}f32", field, lit)),
            "Expected {}_f32 for field {}. Got:\n{}",
            lit,
            field,
            rust
        );
    }
    assert!(
        !rust.contains("_f64"),
        "Should not use f64 for Vec3 fields. Got:\n{}",
        rust
    );
}

/// Struct in Vec::push: cells.push(Cell { cost: 1.0 })
#[test]
fn test_struct_in_vec_push() {
    let source = r#"
pub struct AStarCell {
    pub walkable: bool,
    pub cost: f32,
}

pub fn create_cells() -> Vec<AStarCell> {
    let mut cells = Vec::new()
    cells.push(AStarCell { walkable: true, cost: 1.0 })
    cells
}
"#;

    let rust = test_utils::compile_single(source);
    assert!(
        rust.contains("cost: 1.0_f32") || rust.contains("cost: 1.0f32"),
        "Expected 1.0_f32 in Vec::push. Got:\n{}",
        rust
    );
    assert!(
        !rust.contains("cost: 1.0_f64"),
        "Should NOT generate f64. Got:\n{}",
        rust
    );
}

/// f64 field: literal should be f64 (ensure we don't over-constrain)
#[test]
fn test_f64_field_gets_f64() {
    let source = r#"
pub struct Precise {
    pub value: f64,
}

pub fn create() -> Precise {
    Precise { value: 3.14159 }
}
"#;

    let rust = test_utils::compile_single(source);
    assert!(
        rust.contains("value: 3.14159_f64") || rust.contains("value: 3.14159f64"),
        "Expected 3.14159_f64 when field is f64. Got:\n{}",
        rust
    );
}

/// Mixed f32/f64 in same struct
#[test]
fn test_mixed_f32_f64_fields() {
    let source = r#"
pub struct Mixed {
    pub low: f32,
    pub high: f64,
}

pub fn create() -> Mixed {
    Mixed { low: 0.5, high: 1.5 }
}
"#;

    let rust = test_utils::compile_single(source);
    assert!(
        rust.contains("low: 0.5_f32") || rust.contains("low: 0.5f32"),
        "low (f32) should get _f32. Got:\n{}",
        rust
    );
    assert!(
        rust.contains("high: 1.5_f64") || rust.contains("high: 1.5f64"),
        "high (f64) should get _f64. Got:\n{}",
        rust
    );
}

/// TDD E0308: Struct with tuple fields - Keyframe { rotation: (0.0, 0.0, 0.0, 1.0) }
/// Bug: Tuple elements in struct literal default to f64 when field type is (f32, f32, f32, f32)
#[test]
fn test_struct_tuple_field_f32() {
    let source = r#"
pub struct Keyframe {
    pub rotation: (f32, f32, f32, f32),
    pub scale: (f32, f32, f32),
}

pub fn default_keyframe() -> Keyframe {
    Keyframe {
        rotation: (0.0, 0.0, 0.0, 1.0),
        scale: (1.0, 1.0, 1.0),
    }
}
"#;

    let rust = test_utils::compile_single(source);
    assert!(
        !rust.contains("_f64"),
        "Tuple fields (rotation, scale) should infer f32 from struct. Got:\n{}",
        rust
    );
    assert!(
        rust.contains("0.0_f32") || rust.contains("0.0f32"),
        "Expected f32 literals in tuple. Got:\n{}",
        rust
    );
}

/// ADR-0051 D3 (NUM-ALIAS): a `type` alias is a synonym, so a literal takes the width of the alias's target in
/// every position: a struct field, a scalar field and a function argument.
#[test]
fn test_struct_tuple_field_with_type_alias() {
    let source = r#"
pub type Quat = (f32, f32, f32, f32)
pub type Speed = f32

pub struct Keyframe {
    pub rotation: Quat,
    pub scale: (f32, f32, f32),
    pub speed: Speed,
}

pub fn default_keyframe() -> Keyframe {
    Keyframe {
        rotation: (0.0, 0.0, 0.0, 1.0),
        scale: (1.0, 1.0, 1.0),
        speed: 2.5,
    }
}

pub fn spin(q: Quat) -> f32 {
    q.3
}

pub fn spin_identity() -> f32 {
    spin((0.0, 0.0, 0.0, 1.0))
}
"#;

    let rust = test_utils::compile_single(source);
    assert!(
        rust.contains("rotation: (0.0_f32, 0.0_f32, 0.0_f32, 1.0_f32)"),
        "D3: a tuple field declared through an alias takes the target's f32 width. Got:\n{}",
        rust
    );
    assert!(
        rust.contains("speed: 2.5_f32"),
        "D3: a scalar field declared through an alias takes the target's f32 width. Got:\n{}",
        rust
    );
    assert!(
        rust.contains("spin((0.0_f32, 0.0_f32, 0.0_f32, 1.0_f32))"),
        "D3: an argument for a formal declared through an alias takes the target's f32 width. Got:\n{}",
        rust
    );
    assert!(!rust.contains("_f64"), "D3: no literal in this program is f64. Got:\n{}", rust);
}

/// Unconstrained literal (no struct context) defaults to f64
#[test]
fn test_unconstrained_defaults_to_f64() {
    let source = r#"
pub fn standalone() -> f64 {
    2.718
}
"#;

    let rust = test_utils::compile_single(source);
    assert!(
        rust.contains("2.718_f64") || rust.contains("2.718f64"),
        "Unconstrained literal should default to f64. Got:\n{}",
        rust
    );
}

// ADR-0051 D3: an alias is a synonym in every declared position, not only struct fields. Each
// literal below gets its width only from a position declared through `Speed`; with the alias
// left unexpanded it would default to f64.
#[test]
fn test_type_alias_width_in_every_declared_position() {
    let source = r#"
pub type Speed = f32

pub enum Motion {
    Glide(Speed),
    Rest,
}

pub fn base() -> Speed {
    1.0
}

pub fn doubled(s: Speed) -> Speed {
    s * 2.0
}

pub fn boosted() -> Speed {
    base() + 4.0
}

pub fn annotated() -> Speed {
    let s: Speed = 1.5
    s
}

pub fn rated() -> Speed {
    const RATE: Speed = 0.5
    RATE
}

pub fn glide(m: Motion) -> Speed {
    match m {
        Motion::Glide(v) => v * 3.0,
        Motion::Rest => base(),
    }
}
"#;

    let rust = test_utils::compile_single(source);
    for (needle, position) in [
        ("1.0_f32", "a return declared through an alias"),
        (
            "s * 2.0_f32",
            "a formal declared through an alias, read in the body",
        ),
        (
            "base() + 4.0_f32",
            "a call result whose return is declared through an alias",
        ),
        ("1.5_f32", "a `let` annotated with an alias"),
        ("0.5_f32", "a `const` declared through an alias"),
        ("v * 3.0_f32", "an enum payload declared through an alias"),
    ] {
        assert!(
            rust.contains(needle),
            "D3: {position} takes the target's f32 width (`{needle}`). Got:\n{rust}"
        );
    }
    assert!(
        !rust.contains("_f64"),
        "D3: no literal in this program is f64. Got:\n{rust}"
    );
}

/// ADR-0051 D3 (NUM-ALIAS): `const` and `static` initializers, at item and statement position, read their declared
/// type through nested aliases (`A = B`, `B = f32`) the same way struct fields do.
#[test]
fn test_const_and_static_through_nested_alias_take_target_width() {
    let source = r#"
pub type Base = f32
pub type Speed = Base

pub const LIMIT: Speed = 9.5

pub static START: Speed = 0.25

pub fn rated() -> Speed {
    const RATE: Speed = 0.5
    RATE
}

pub fn pinned() -> Speed {
    static PIN: Speed = 7.5
    PIN
}
"#;

    let rust = test_utils::compile_single(source);
    for needle in ["9.5_f32", "0.25_f32", "0.5_f32", "7.5_f32"] {
        assert!(
            rust.contains(needle),
            "D3: a const/static declared through a nested alias takes f32 (`{needle}`). Got:\n{rust}"
        );
    }
    assert!(!rust.contains("_f64"), "D3: no literal in this program is f64. Got:\n{rust}");
}

/// ADR-0051 D3 (NUM-ALIAS): a cyclic alias (`A = B`, `B = A`) must not overflow the stack; the literal keeps the
/// default width because no alias chain reaches a float.
#[test]
fn test_alias_cycle_terminates_with_default_width() {
    let source = r#"
pub type A = B
pub type B = A

pub const X: A = 0.5
"#;

    let rust = test_utils::compile_single(source);
    assert!(
        rust.contains("0.5_f64"),
        "D3: a cyclic alias gets the default width and compiles without hanging. Got:\n{rust}"
    );
}

/// ADR-0051 D3 (NUM-ALIAS): a generic alias substitutes its arguments (`Pair<f32>` is `(f32, f32)`), and an alias
/// declared in a module resolves for declarations inside that module.
#[test]
fn test_generic_and_module_alias_take_target_width() {
    let source = r#"
pub type Pair<T> = (T, T)

pub const ORIGIN: Pair<f32> = (0.5, 1.5)

pub mod units {
    pub type Meters = f32

    pub const REACH: Meters = 2.5
}
"#;

    let rust = test_utils::compile_single(source);
    assert!(
        rust.contains("(0.5_f32, 1.5_f32)"),
        "D3: a generic alias substitutes its arguments. Got:\n{rust}"
    );
    assert!(
        rust.contains("2.5_f32"),
        "D3: a module-local alias resolves to its target width. Got:\n{rust}"
    );
    assert!(!rust.contains("_f64"), "D3: no literal in this program is f64. Got:\n{rust}");
}

/// ADR-0051 D3 (NUM-ALIAS): a `const` and a typed `let` inside a function body take their element widths through a
/// generic tuple alias. The function returns nothing, so no return type supplies a fallback width.
///
/// Must fail without the element-wise walk in float inference (`constrain_value_to_declared`): the f32 constraint
/// then lands only on the tuple as a whole, both literals in each tuple print `_f64`, and the first assertion
/// (`(0.25_f32, 0.75_f32)`) fails.
#[test]
fn test_tuple_alias_in_function_body_takes_element_width() {
    let source = r#"
pub type Pair<T> = (T, T)

pub fn touch() {
    const P: Pair<f32> = (0.25, 0.75)
    let q: Pair<f32> = (3.5, 4.5)
}
"#;

    let rust = test_utils::compile_single(source);
    assert!(
        rust.contains("(0.25_f32, 0.75_f32)"),
        "D3: a const in a function body takes each element's width from a generic tuple alias. Got:\n{rust}"
    );
    assert!(
        rust.contains("(3.5_f32, 4.5_f32)"),
        "D3: a typed let takes each element's width from a generic tuple alias. Got:\n{rust}"
    );
    assert!(!rust.contains("_f64"), "D3: no literal in this program is f64. Got:\n{rust}");
}

/// ADR-0051 D3 (NUM-ALIAS): the element walk recurses. A tuple of tuple aliases and an array of tuple aliases constrain
/// every leaf literal.
///
/// Must fail without the element-wise walk in float inference (`constrain_value_to_declared`): the nested tuple's
/// leaves default to f64, and the first assertion (`((0.5_f32, 1.5_f32), (2.5_f32, 3.5_f32))`) fails.
#[test]
fn test_nested_tuple_alias_takes_element_width() {
    let source = r#"
pub type Pair<T> = (T, T)
pub type Segment = (Pair<f32>, Pair<f32>)

pub const SEG: Segment = ((0.5, 1.5), (2.5, 3.5))

pub const PTS: [Pair<f32>; 2] = [(4.5, 5.5), (6.5, 7.5)]
"#;

    let rust = test_utils::compile_single(source);
    assert!(
        rust.contains("((0.5_f32, 1.5_f32), (2.5_f32, 3.5_f32))"),
        "D3: a nested tuple alias constrains every leaf. Got:\n{rust}"
    );
    assert!(
        rust.contains("[(4.5_f32, 5.5_f32), (6.5_f32, 7.5_f32)]"),
        "D3: an array of tuple aliases constrains every leaf. Got:\n{rust}"
    );
    assert!(!rust.contains("_f64"), "D3: no literal in this program is f64. Got:\n{rust}");
}

/// ADR-0051 D3 (NUM-ALIAS): an alias named by its module path (`units::Meters`) resolves to the alias that module
/// declares, in a `const`, a `static`, a struct field and a function formal. Unresolved, each literal would default to
/// f64.
#[test]
fn test_module_qualified_alias_takes_target_width() {
    let source = r#"
pub mod units {
    pub type Meters = f32
}

pub const R: units::Meters = 2.5

pub static S: units::Meters = 0.75

pub struct Probe {
    pub reach: units::Meters,
}

pub fn probe() -> Probe {
    Probe { reach: 1.25 }
}

pub fn half(x: units::Meters) -> units::Meters {
    x * 0.5
}
"#;

    let rust = test_utils::compile_single(source);
    for (needle, position) in [
        ("2.5_f32", "a `const` declared as `units::Meters`"),
        ("0.75_f32", "a `static` declared as `units::Meters`"),
        (
            "reach: 1.25_f32",
            "a struct field declared as `units::Meters`",
        ),
        (
            "x * 0.5_f32",
            "a formal declared as `units::Meters`, read in the body",
        ),
    ] {
        assert!(
            rust.contains(needle),
            "D3: {position} takes the target's f32 width (`{needle}`). Got:\n{rust}"
        );
    }
    assert!(
        !rust.contains("_f64"),
        "D3: no literal in this program is f64. Got:\n{rust}"
    );
}

/// ADR-0051 D3 (NUM-ALIAS): two modules may each declare an alias of one name with different targets. Each alias is
/// its own declaration: a bare name inside its module and a qualified path outside both resolve to that module's
/// alias, never to whichever module registered last.
#[test]
fn test_same_alias_name_in_two_modules_resolves_by_module() {
    let source = r#"
pub mod a {
    pub type Speed = f32

    pub const A_LOCAL: Speed = 1.5
}

pub mod b {
    pub type Speed = f64

    pub const B_LOCAL: Speed = 2.5
}

pub const A_ROOT: a::Speed = 3.5

pub const B_ROOT: b::Speed = 4.5
"#;

    let rust = test_utils::compile_single(source);
    for (needle, position) in [
        ("1.5_f32", "a bare `Speed` inside `a`"),
        ("2.5_f64", "a bare `Speed` inside `b`"),
        ("3.5_f32", "`a::Speed` at the root"),
        ("4.5_f64", "`b::Speed` at the root"),
    ] {
        assert!(
            rust.contains(needle),
            "D3: {position} takes its own module's alias width (`{needle}`). Got:\n{rust}"
        );
    }
}

/// ADR-0051 D3 (NUM-ALIAS): `use units::Meters` brings that alias into scope, so a bare `Meters` is the one `units`
/// declares, even where another module declares a `Meters` of a different width.
#[test]
fn test_imported_alias_resolves_through_use() {
    let source = r#"
use units::Meters

pub mod units {
    pub type Meters = f32
}

pub mod wide {
    pub type Meters = f64
}

pub const R: Meters = 2.5

pub fn half(x: Meters) -> Meters {
    x * 0.5
}
"#;

    let rust = test_utils::compile_single(source);
    assert!(
        rust.contains("2.5_f32"),
        "D3: a `const` declared as an imported alias takes the imported target's f32 width. Got:\n{rust}"
    );
    assert!(
        rust.contains("x * 0.5_f32"),
        "D3: a formal declared as an imported alias takes the imported target's f32 width. Got:\n{rust}"
    );
    assert!(
        !rust.contains("_f64"),
        "D3: no literal in this program is f64. Got:\n{rust}"
    );
}

/// ADR-0051 D3 (NUM-ALIAS): `use units::*` binds every alias `units` declares, the way it binds its structs, so a bare
/// `Meters` is the one `units` declares in every declared position, even where another module declares a `Meters` of
/// a different width.
#[test]
fn test_glob_imported_alias_takes_target_width() {
    let source = r#"
use units::*

pub mod units {
    pub type Meters = f32
}

pub mod wide {
    pub type Meters = f64
}

pub const R: Meters = 2.5
pub static S: Meters = 0.75

pub struct Probe {
    pub reach: Meters,
}

pub fn probe() -> Probe {
    Probe { reach: 1.25 }
}

pub fn half(x: Meters) -> Meters {
    x * 0.5
}
"#;

    let rust = test_utils::compile_single(source);
    for (literal, position) in [
        ("2.5_f32", "a `const`"),
        ("0.75_f32", "a `static`"),
        ("reach: 1.25_f32", "a struct field"),
        ("x * 0.5_f32", "a formal"),
    ] {
        assert!(
            rust.contains(literal),
            "D3: {position} declared as a glob-imported alias takes the imported target's f32 width. Got:\n{rust}"
        );
    }
    assert!(
        !rust.contains("_f64"),
        "D3: no literal in this program is f64. Got:\n{rust}"
    );
}

/// ADR-0051 D3 (NUM-ALIAS): two glob imports each bind their own module's aliases. `wide` declares both names with
/// the opposite widths and is not imported, so each bare name follows the module its glob names.
#[test]
fn test_glob_imports_bind_aliases_over_same_name_in_other_module() {
    let source = r#"
use units::*
use clock::*

pub mod units {
    pub type Meters = f32
}

pub mod clock {
    pub type Seconds = f64
}

pub mod wide {
    pub type Meters = f64
    pub type Seconds = f32
}

pub const REACH: Meters = 1.5
pub const DELAY: Seconds = 2.5
"#;

    let rust = test_utils::compile_single(source);
    assert!(
        rust.contains("1.5_f32"),
        "D3: `Meters` is the alias `use units::*` binds (f32), not `wide::Meters`. Got:\n{rust}"
    );
    assert!(
        rust.contains("2.5_f64"),
        "D3: `Seconds` is the alias `use clock::*` binds (f64), not `wide::Seconds`. Got:\n{rust}"
    );
    assert!(
        !rust.contains("1.5_f64") && !rust.contains("2.5_f32"),
        "D3: neither constant takes `wide`'s width. Got:\n{rust}"
    );
}
