//! `wj check` rejects a method a `json::Value` does not have, from the table the interpreter's registrations are held to
//! (`stdlib_surface::json_receivers`), so check and run agree.

use std::path::Path;
use windjammer::check::check_sources;

fn errors(src: &str) -> Vec<(String, String)> {
    check_sources(Path::new("."), &[("t.wj".to_string(), src.to_string())]).into_iter().filter(|d| d.is_error()).map(|d| (d.code, d.message)).collect()
}

fn fixture(name: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/json_method").join(name)).unwrap()
}

#[test]
fn an_unknown_method_on_a_json_value_fails_check() {
    let e = errors(&fixture("unknown_method.wj"));
    assert!(e.iter().any(|(c, m)| c == "WJ0015" && m.contains("`len`") && m.contains("json::Value")), "{e:?}");
}

#[test]
fn a_real_json_method_and_the_module_functions_pass_check() {
    let e = errors(&fixture("real_method.wj"));
    assert!(e.is_empty(), "{e:?}");
}

#[test]
fn the_value_is_found_by_annotation_and_by_unwrapped_results() {
    for src in [
        "use std::json\nfn f(v: json::Value) -> int {\n    v.len()\n}\nfn main() {\n}\n",
        "use std::json\nfn main() {\n    let v = json::parse(\"[1]\").unwrap()\n    println(\"${v.len()}\")\n}\n",
        "use std::json\nfn main() -> Result<int, string> {\n    let v = json::parse(\"[1]\")?\n    println(\"${v.is_array()}\")\n    Ok(1)\n}\n",
    ] {
        let e = errors(src);
        assert!(e.iter().any(|(c, _)| c == "WJ0015"), "{src}\n=> {e:?}");
    }
}

#[test]
fn a_project_type_named_like_the_json_type_keeps_its_methods() {
    let e = errors("struct Json { n: int }\nimpl Json {\n    fn len(self) -> int { self.n }\n}\nfn f(v: Json) -> int {\n    v.len()\n}\nfn main() {\n}\n");
    assert!(e.is_empty(), "{e:?}");
}
