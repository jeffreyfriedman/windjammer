// Fixture: five heuristic sites in code (one name comparison, four fallback/legacy tokens), none counted in the test module.
fn route(name: &str) -> i32 {
    if name == "len" {
        return 1;
    }
    // a "fallback" in a comment is not a site
    let fallback = 2;
    let legacy_path = 3;
    fallback + legacy_path
}

#[cfg(test)]
mod tests {
    #[test]
    fn t() {
        let name = "x";
        assert!(name == "len");
        let fallback = 1;
    }
}
