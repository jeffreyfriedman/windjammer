//! `map[key] += text` copies the added text first only when the added text reads the same map. That is decided from the
//! map's declared value type and the value's syntax tree, not from whether the root's name occurs in the generated text.

#[path = "common/test_utils.rs"]
mod test_utils;

fn generate(body: &str) -> String {
    let source = format!("use std::collections::HashMap\n\nfn run(t: HashMap<string, string>, other: string) {{\n{body}\n}}\n");
    test_utils::compile_single_result(&source).expect("the program compiles")
}

/// The map is `t` and the added text is `other`: the letter `t` is inside `other`, but no read of the map is.
#[test]
fn a_name_inside_the_added_text_is_not_a_read_of_the_map() {
    let rust = generate("    t[\"a\"] += other");
    assert!(!rust.contains("String::from(&other)"), "{rust}");
}

#[test]
fn an_added_entry_of_the_same_map_is_copied_first() {
    let rust = generate("    t[\"a\"] += t[\"b\"]");
    assert!(rust.contains("let value = String::from("), "{rust}");
}
