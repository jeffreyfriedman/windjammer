#![cfg(not(any(
    feature = "parser_tests",
    feature = "analyzer_tests",
    feature = "codegen_tests",
    feature = "interpreter_tests",
    feature = "conformance_tests",
    feature = "integration_tests",
)))]

#[path = "common/test_utils.rs"]
mod test_utils;

/// A match arm binding is a local of its arm: in a method of a struct with a same-named field, `Some(h) => h`
/// returns the binding. The match-as-value path emitted `Some(h) => self.h`, so `let spot = match found { .. }`
/// had the field's type (rustc E0609 `no field needs_card on type Host` in Sea-Game's router).
#[test]
fn test_match_value_arm_binding_shadows_self_field() {
    let source = r#"
pub struct Spot { pub card: string }
pub struct Host { pub n: int }
pub struct R { pub h: Host, pub found: Option<Spot> }

impl R {
    fn pick(self, found: Option<Spot>) -> string {
        let spot = match found {
            Some(h) => h,
            None => Spot { card: "" },
        }
        spot.card
    }
}
"#;
    let generated = test_utils::compile_single(source);
    assert!(
        !generated.contains("Some(h) => self.h"),
        "the arm binding `h` shadows the field `self.h`. Got:\n{}",
        generated
    );
    assert!(generated.contains("Some(h) => h"), "the arm returns its binding. Got:\n{}", generated);
}

/// A guard sees the arm's bindings too, in the match-as-value and the statement forms.
#[test]
fn test_match_guard_binding_shadows_self_field() {
    let source = r#"
pub struct R { pub h: int, pub k: int }

impl R {
    fn value(self, found: Option<int>) -> int {
        let v = match found {
            Some(h) if h > 2 => h,
            _ => 0,
        }
        v
    }
    fn stmt(self, found: Option<int>) -> int {
        match found {
            Some(k) if k > 2 => { return k }
            _ => { return 0 }
        }
    }
}
"#;
    let generated = test_utils::compile_single(source);
    assert!(
        !generated.contains("if self.h > 2") && !generated.contains("if self.k > 2"),
        "a guard reads the arm binding, not the field. Got:\n{}",
        generated
    );
}
