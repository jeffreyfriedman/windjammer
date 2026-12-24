//! Return types that name a generic runtime struct (`arena::Handle<T>`): the scanner keeps only the base name,
//! which is not a valid Rust type on its own, so such returns become `Type::Infer`.

use super::parse_function_signature;
use super::FunctionSignature;
use super::Type;

/// `pub struct Name<..>` declared in a runtime file (e.g. `arena::Handle<T>`).
pub(super) fn generic_struct_names(content: &str) -> std::collections::HashSet<String> {
    content
        .lines()
        .filter_map(|l| l.trim().strip_prefix("pub struct "))
        .filter_map(|r| r.split_once('<').map(|(n, _)| n.trim().to_string()))
        .filter(|n| !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .collect()
}

/// The scanner keeps only the base name of a return type (`Handle<T>` -> `Handle`). For a generic struct of the
/// same file that bare name is not a valid Rust type, so let rustc infer it instead (`Vec<_>`, no annotation).
pub(super) fn erase_generic_struct_return(
    sig: &mut FunctionSignature,
    generic_structs: &std::collections::HashSet<String>,
) {
    if let Some(Type::Custom(n)) = &sig.return_type {
        if generic_structs.contains(n) {
            sig.return_type = Some(Type::Infer);
        }
    }
}

/// The generic struct names of one file's content, computed on first use and then reused for every signature in it.
pub(super) struct FileGenerics<'a> {
    content: &'a str,
    names: std::cell::OnceCell<std::collections::HashSet<String>>,
    aliases: std::cell::OnceCell<Vec<(String, String, String)>>,
}

impl<'a> FileGenerics<'a> {
    pub(super) fn new(content: &'a str) -> Self {
        FileGenerics { content, names: std::cell::OnceCell::new(), aliases: std::cell::OnceCell::new() }
    }

    fn aliases(&self) -> &[(String, String, String)] {
        self.aliases.get_or_init(|| result_aliases(self.content))
    }

    fn names(&self) -> &std::collections::HashSet<String> {
        self.names.get_or_init(|| generic_struct_names(self.content))
    }
}

/// The one-parameter result aliases of one file (`pub type NetResult<T> = Result<T, String>;`): `NetResult` -> `T`, the
/// target.
fn result_aliases(content: &str) -> Vec<(String, String, String)> {
    let alias = |line: &str| {
        let (head, target) = line.trim().strip_prefix("pub type ")?.strip_suffix(';')?.split_once('=')?;
        let (name, param) = head.trim().strip_suffix('>')?.split_once('<')?;
        (target.trim().starts_with("Result<") && !param.contains(',')).then(|| (name.to_string(), param.trim().to_string(), target.trim().to_string()))
    };
    content.lines().filter_map(alias).collect()
}

/// `-> NetResult<Vec<u8>>` as the type it stands for, `-> Result<Vec<u8>, String>`: the scanner would keep only the name
/// `NetResult`, and the length of what a socket read would have no type.
fn expand_result_alias(header: &str, aliases: &[(String, String, String)]) -> Option<String> {
    let (at, (name, param, target)) = aliases.iter().find_map(|alias| Some((header.find(&format!("-> {}<", alias.0))?, alias)))?;
    let (before, ret) = (&header[..at], &header[at + 3..]);
    let open = name.len();
    let mut depth = 0usize;
    let close = ret.char_indices().skip_while(|(i, _)| *i < open).find_map(|(i, c)| {
        depth = match c {
            '<' => depth + 1,
            '>' => depth - 1,
            _ => depth,
        };
        (depth == 0).then_some(i)
    })?;
    let expanded = target.replacen(&format!("<{param},"), &format!("<{},", &ret[open + 1..close]), 1);
    Some(format!("{before}-> {expanded}{}", &ret[close + 1..]))
}

/// `parse_function_signature` plus the generic-struct return erasure for the file `generics` describes.
pub(super) fn parse_sig(line: &str, module: &str, generics: &FileGenerics) -> Option<FunctionSignature> {
    let expanded = expand_result_alias(line, generics.aliases());
    let mut sig = parse_function_signature(expanded.as_deref().unwrap_or(line), module)?;
    if matches!(&sig.return_type, Some(Type::Custom(_))) {
        erase_generic_struct_return(&mut sig, generics.names());
    }
    Some(sig)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_alias_of_the_file_is_read_as_the_result_it_stands_for() {
        let generics = FileGenerics::new("pub type NetResult<T> = Result<T, String>;\n");
        let sig = parse_sig("pub fn read(&mut self, max: i64) -> NetResult<Vec<u8>> {", "net", &generics).expect("signature");
        let expected = Type::Result(Box::new(Type::Vec(Box::new(Type::Custom("u8".into())))), Box::new(Type::String));
        assert_eq!(sig.return_type, Some(expected));
    }
}
