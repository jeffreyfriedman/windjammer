//! Cargo.toml generation for single-file and multi-file Windjammer builds.
//!
//! TDD FIX (Bug #2): Detect test files and generate [[bin]]/[[test]] targets.
//! Used by compiler for single-file builds (wj CLI uses this path).

pub(crate) mod dependency_management;
mod feature_management;
pub(crate) mod runtime_features;
mod toml_generation;

use crate::CompilationTarget;
use anyhow::Result;
use std::fs;
use std::path::Path;
use crate::compiler_config::CompilerConfig;

use toml_generation::{infer_project_name, write_cargo_toml};

/// File type for Cargo target generation
#[derive(Debug, PartialEq)]
enum RustFileType {
    Test,    // Contains #[test] functions
    Binary,  // Contains fn main()
    Library, // Neither (just library code)
}

/// Detect what type of Rust file this is by scanning its contents
fn detect_rust_file_type(path: &Path) -> RustFileType {
    if let Ok(contents) = fs::read_to_string(path) {
        let has_main = contents.contains("fn main()") || contents.contains("fn main(");
        let has_test = contents.contains("#[test]");

        if has_main {
            RustFileType::Binary
        } else if has_test {
            RustFileType::Test
        } else {
            RustFileType::Library
        }
    } else {
        RustFileType::Library
    }
}

/// Generate Cargo.toml for single-file builds.
/// Called by compiler::build_project_ext when target is Rust.
pub fn generate_single_file_cargo_toml(
    output_dir: &Path,
    source_dir: &Path,
    target: CompilationTarget,
) -> Result<()> {
    generate_single_file_cargo_toml_with_config(
        output_dir,
        source_dir,
        target,
        &CompilerConfig::default(),
    )
}

/// `[[bin]]` sections for the runners of this build: each root-level `.wj` file of the source tree that declares its
/// own top-level `fn main` (not `main.wj`, which has its own section) and was generated beside `lib.rs`, named after
/// the file, in file-name order. A leftover `.rs` with a `fn main` from an earlier build has no such source and gets none.
pub(crate) fn extra_bin_sections(output_dir: &Path, source_dir: &Path) -> String {
    let has_main = |text: &str| {
        text.lines().any(|l| ["fn main(", "pub fn main(", "async fn main(", "pub async fn main("].iter().any(|p| l.trim_end().starts_with(p)))
    };
    let mut stems: Vec<String> = Vec::new();
    for dir in [source_dir.to_path_buf(), source_dir.join("src")] {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let Some(stem) = p.file_stem().and_then(|s| s.to_str()).map(str::to_string) else { continue };
            let wj = p.extension().is_some_and(|x| x == "wj");
            if wj && stem != "main" && std::fs::read_to_string(&p).is_ok_and(|t| has_main(&t)) && output_dir.join(format!("{stem}.rs")).is_file() {
                stems.push(stem);
            }
        }
    }
    stems.sort();
    stems.dedup();
    stems.iter().map(|s| format!("[[bin]]\nname = \"{s}\"\npath = \"{s}.rs\"\n\n")).collect()
}

/// The `.rs` file names directly in `output_dir`, sorted. `read_dir` order is filesystem dependent (APFS sorts, ext4
/// hashes), so every manifest decision that walks the directory starts from this list: the same sources give the same
/// Cargo.toml on every OS. The sort is `String` byte order on purpose (no locale collation), so it is the same
/// everywhere.
pub(crate) fn sorted_rs_files(output_dir: &Path) -> Vec<String> {
    let mut files: Vec<String> = std::fs::read_dir(output_dir)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| e.file_name().to_str().map(str::to_string))
                .filter(|n| n.ends_with(".rs"))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
}

/// The root module among the emitted `files`: the one file that no emitted file declares as a module, where a
/// declaration is a file-level `mod` item read with `syn` ([`crate::project_paths::declared_modules`]). Decided by the
/// crate graph alone: with no such file, several, or a file that is not valid Rust, there is no root (`None`), never a
/// pick by name or listing order.
fn pick_lib_root<'a>(files: &'a [String], texts: &[String]) -> Option<&'a str> {
    let mut declared = std::collections::BTreeSet::new();
    for text in texts {
        declared.extend(crate::project_paths::declared_modules(text)?);
    }
    let mut roots = files
        .iter()
        .filter(|f| !declared.contains(f.strip_suffix(".rs").unwrap_or(f)));
    match (roots.next(), roots.next()) {
        (Some(root), None) => Some(root.as_str()),
        _ => None,
    }
}

/// The crate-root file (relative name) of a generated output directory: the one root picker behind native
/// library-only `[lib] path` and both WASM manifest writers (through `resolve_wasm_lib_path`). `lib.rs`, else `mod.rs`
/// (the roots the module generator writes; WASM output gets them too), else the one top-level non-`main.rs` file that
/// no sibling declares as a module (see [`pick_lib_root`]). `None` when the declarations do not single one out.
pub(crate) fn lib_root_file(output_dir: &Path) -> Option<String> {
    for fixed in ["lib.rs", "mod.rs"] {
        if output_dir.join(fixed).is_file() {
            return Some(fixed.to_string());
        }
    }
    let files: Vec<String> = sorted_rs_files(output_dir)
        .into_iter()
        .filter(|f| f != "main.rs")
        .collect();
    if let [only] = files.as_slice() {
        return Some(only.clone());
    }
    let texts: Vec<String> = files
        .iter()
        .map(|f| fs::read_to_string(output_dir.join(f)).unwrap_or_default())
        .collect();
    pick_lib_root(&files, &texts).map(str::to_string)
}

/// Generate Cargo.toml honoring `config` (`skip_cargo_toml_generation`, `runtime_path`).
pub fn generate_single_file_cargo_toml_with_config(
    output_dir: &Path,
    source_dir: &Path,
    target: CompilationTarget,
    config: &CompilerConfig,
) -> Result<()> {
    if target != CompilationTarget::Rust {
        return Ok(());
    }
    if config.skip_cargo_toml_generation {
        return Ok(());
    }

    let has_lib_rs = output_dir.join("lib.rs").exists();
    let has_main_rs = output_dir.join("main.rs").exists();
    let has_mod_rs = output_dir.join("mod.rs").exists();

    let project_name = infer_project_name(source_dir);
    let lib_name = project_name.replace('-', "_"); // Rust lib names can't have hyphens

    // Multi-file CLI: keep domain in [lib] and wire src/main.wj as [[bin]].
    let lib_or_bin_section = if has_lib_rs && has_main_rs {
        format!(
            "[lib]\nname = \"{}\"\npath = \"lib.rs\"\n\n[[bin]]\nname = \"{}\"\npath = \"main.rs\"\n\n{}",
            lib_name, project_name, extra_bin_sections(output_dir, source_dir)
        )
    } else if has_lib_rs {
        format!("[lib]\nname = \"{}\"\npath = \"lib.rs\"\n\n{}", lib_name, extra_bin_sections(output_dir, source_dir))
    } else if has_mod_rs && has_main_rs {
        format!(
            "[lib]\nname = \"{}\"\npath = \"mod.rs\"\n\n[[bin]]\nname = \"{}\"\npath = \"main.rs\"\n\n",
            lib_name, project_name
        )
    } else if has_mod_rs {
        format!("[lib]\nname = \"{}\"\npath = \"mod.rs\"\n\n", lib_name)
    } else if has_main_rs {
        format!(
            "[[bin]]\nname = \"{}\"\npath = \"main.rs\"\n\n",
            project_name
        )
    } else {
        // TDD FIX (Bug #2): Detect file type and generate [[bin]] or [[test]]
        let mut target_sections = Vec::new();
        let mut has_library_only = false;

        for filename in sorted_rs_files(output_dir) {
            if filename == "lib.rs" {
                continue;
            }
            let target_name = filename.strip_suffix(".rs").unwrap_or(&filename);
            match detect_rust_file_type(&output_dir.join(&filename)) {
                RustFileType::Test => {
                    target_sections.push(format!(
                        "[[test]]\nname = \"{}\"\npath = \"{}\"\n",
                        target_name, filename
                    ));
                }
                RustFileType::Binary => {
                    target_sections.push(format!(
                        "[[bin]]\nname = \"{}\"\npath = \"{}\"\n",
                        target_name, filename
                    ));
                }
                RustFileType::Library => {
                    has_library_only = true;
                }
            }
        }

        if !target_sections.is_empty() {
            format!("{}\n", target_sections.join("\n"))
        } else if has_library_only {
            // Library-only: the root module is the [lib]; no [[bin]] or [[test]].
            match lib_root_file(output_dir).as_deref() {
                Some(filename) => {
                    let target_name = filename.strip_suffix(".rs").unwrap_or(filename);
                    let lib_section = format!(
                        "[lib]\nname = \"{}\"\npath = \"{}\"\n\n",
                        target_name.replace('-', "_"),
                        filename
                    );
                    return write_cargo_toml(output_dir, source_dir, &lib_section, config);
                }
                None => String::new(),
            }
        } else {
            String::new()
        }
    };

    if lib_or_bin_section.is_empty() && !has_lib_rs && !has_main_rs {
        // No .rs files found - skip Cargo.toml
        return Ok(());
    }

    write_cargo_toml(output_dir, source_dir, &lib_or_bin_section, config)
}

pub(crate) mod runtime_alignment;
pub(crate) use toml_generation::find_wj_config;
pub use toml_generation::infer_configured_package_name;
pub use toml_generation::infer_project_name_from;
pub(crate) use toml_generation::resolve_wasm_lib_path;
pub use toml_generation::{generate_wasm_cargo_toml, generate_wasm_cargo_toml_with_config};

pub(crate) use dependency_management::{
    find_windjammer_runtime_path, find_windjammer_runtime_path_with, path_to_toml_string, sanitize_path_for_toml,
};

#[cfg(test)]
mod tests {
    use super::toml_generation::{infer_project_name, resolve_package_name_with_existing_cargo};
    use super::*;
    use crate::CompilationTarget;
    use std::fs;

    #[test]
    fn test_generate_cargo_toml_for_binary() {
        let temp = std::env::temp_dir().join("wj_cargo_test");
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();
        fs::write(temp.join("hello.rs"), "fn main() { println!(\"hi\"); }").unwrap();

        let result = generate_single_file_cargo_toml(&temp, &temp, CompilationTarget::Rust);
        assert!(
            result.is_ok(),
            "generate_single_file_cargo_toml failed: {:?}",
            result.err()
        );

        let cargo_toml = fs::read_to_string(temp.join("Cargo.toml")).unwrap();
        assert!(
            cargo_toml.contains("[[bin]]"),
            "Should have [[bin]]: {}",
            cargo_toml
        );
        assert!(
            cargo_toml.contains("name = \"hello\""),
            "Should have name: {}",
            cargo_toml
        );

        fs::remove_dir_all(&temp).ok();
    }

    #[test]
    fn test_infer_project_name_defaults_to_dir_name_without_config() {
        let temp = std::env::temp_dir().join("wj_infer_default");
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();

        // Falls back to directory name, not "windjammer"
        assert_eq!(infer_project_name(&temp), "wj_infer_default");

        fs::remove_dir_all(&temp).ok();
    }

    #[test]
    fn test_infer_project_name_from_wj_toml() {
        let temp = std::env::temp_dir().join("wj_infer_wjtoml");
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();
        fs::write(
            temp.join("wj.toml"),
            "[package]\nname = \"my-cool-engine\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        assert_eq!(infer_project_name(&temp), "my-cool-engine");
        assert_eq!(
            infer_configured_package_name(&temp).as_deref(),
            Some("my-cool-engine")
        );

        fs::remove_dir_all(&temp).ok();
    }

    #[test]
    fn test_infer_configured_package_name_none_without_toml() {
        let temp = std::env::temp_dir().join("wj_infer_no_toml_cfg");
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();
        assert!(infer_configured_package_name(&temp).is_none());
        // Directory fallback still works for Cargo.toml package naming.
        assert_eq!(infer_project_name(&temp), "wj_infer_no_toml_cfg");
        fs::remove_dir_all(&temp).ok();
    }

    #[test]
    fn test_infer_project_name_wj_toml_takes_precedence_over_game_toml() {
        let temp = std::env::temp_dir().join("wj_infer_precedence");
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();
        fs::write(
            temp.join("wj.toml"),
            "[package]\nname = \"from-wj\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(temp.join("game.toml"), "name = \"from-game\"\n").unwrap();

        assert_eq!(infer_project_name(&temp), "from-wj");

        fs::remove_dir_all(&temp).ok();
    }

    #[test]
    fn test_infer_project_name_src_dir_uses_parent() {
        let temp = std::env::temp_dir().join("wj_infer_src_parent");
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(temp.join("src")).unwrap();

        // When source_dir is "src", use parent directory name
        assert_eq!(infer_project_name(&temp.join("src")), "wj_infer_src_parent");

        fs::remove_dir_all(&temp).ok();
    }

    #[test]
    fn test_infer_project_name_from_game_toml_in_source_dir() {
        let temp = std::env::temp_dir().join("wj_infer_game");
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();
        fs::write(temp.join("game.toml"), r#"name = "My Game""#).unwrap();

        assert_eq!(infer_project_name(&temp), "my-game");

        fs::remove_dir_all(&temp).ok();
    }

    #[test]
    fn test_infer_project_name_from_parent_game_toml() {
        let temp = std::env::temp_dir().join("wj_infer_parent_game");
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(temp.join("src")).unwrap();
        fs::write(temp.join("game.toml"), r#"name = "My Game Title""#).unwrap();

        assert_eq!(infer_project_name(&temp.join("src")), "my-game-title");

        fs::remove_dir_all(&temp).ok();
    }

    #[test]
    fn test_resolve_package_name_preserves_existing_non_windjammer() {
        let temp = std::env::temp_dir().join("wj_pkg_preserve");
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();
        fs::write(
            temp.join("Cargo.toml"),
            r#"[package]
name = "my_project"
version = "0.1.0"
"#,
        )
        .unwrap();

        assert_eq!(
            resolve_package_name_with_existing_cargo(&temp, "windjammer"),
            "my_project"
        );

        fs::remove_dir_all(&temp).ok();
    }

    #[test]
    fn test_resolve_package_name_ignores_stale_windjammer_for_inferred() {
        let temp = std::env::temp_dir().join("wj_pkg_stale");
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();
        fs::write(
            temp.join("Cargo.toml"),
            r#"[package]
name = "windjammer"
version = "0.1.0"
"#,
        )
        .unwrap();

        assert_eq!(
            resolve_package_name_with_existing_cargo(&temp, "my_project"),
            "my_project"
        );

        fs::remove_dir_all(&temp).ok();
    }

    #[test]
    fn test_resolve_package_name_no_existing_file_uses_inferred() {
        let temp = std::env::temp_dir().join("wj_pkg_no_file");
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(&temp).unwrap();

        assert_eq!(
            resolve_package_name_with_existing_cargo(&temp, "windjammer"),
            "windjammer"
        );

        fs::remove_dir_all(&temp).ok();
    }

    #[test]
    fn test_write_cargo_toml_preserves_existing_package_name() {
        let out = std::env::temp_dir().join("wj_write_preserve");
        let src = std::env::temp_dir().join("wj_write_preserve_src");
        let _ = fs::remove_dir_all(&out);
        let _ = fs::remove_dir_all(&src);
        fs::create_dir_all(&out).unwrap();
        fs::create_dir_all(&src).unwrap();

        fs::write(
            out.join("Cargo.toml"),
            r#"# Auto-generated
[package]
name = "my_project"
version = "0.1.0"
edition = "2021"

[workspace]
"#,
        )
        .unwrap();
        fs::write(out.join("lib.rs"), "// lib").unwrap();

        let result = generate_single_file_cargo_toml(&out, &src, CompilationTarget::Rust);
        assert!(result.is_ok(), "{:?}", result.err());

        let cargo = fs::read_to_string(out.join("Cargo.toml")).unwrap();
        assert!(
            cargo.contains("name = \"my_project\""),
            "package name should be preserved: {}",
            cargo
        );

        fs::remove_dir_all(&out).ok();
        fs::remove_dir_all(&src).ok();
    }
}

#[cfg(test)]
mod lib_root_tests {
    use super::pick_lib_root;

    #[test]
    fn support_module_is_never_the_lib_root_whatever_the_listing_order() {
        let program = "mod ffi;\npub struct S;\n".to_string();
        let support = "use super::*;\npub fn noop() {}\n".to_string();
        for names in [["ffi.rs", "program.rs"], ["program.rs", "ffi.rs"]] {
            let texts: Vec<String> = names
                .iter()
                .map(|n| {
                    if *n == "ffi.rs" {
                        support.clone()
                    } else {
                        program.clone()
                    }
                })
                .collect();
            let files: Vec<String> = names.iter().map(|n| n.to_string()).collect();
            assert_eq!(pick_lib_root(&files, &texts), Some("program.rs"));
        }
    }

    /// Every way rustc reads a declaration counts, whatever the visibility or attributes; `#[path]` names the sibling
    /// it loads. Written as the review listed them: `pub(crate) mod`, `#[path] mod`, `#[cfg] mod`, an inline `mod {}`.
    #[test]
    fn every_declaration_form_makes_a_module_not_the_root() {
        for program in [
            "pub(crate) mod a_util;\npub struct S;\n",
            "#[path = \"a_util.rs\"]\nmod helpers;\n",
            "#[path = \"a_util/mod.rs\"]\nmod helpers;\n",
            "#[cfg(target_arch = \"wasm32\")]\npub mod a_util;\n",
            "pub(in crate) mod a_util;\n",
        ] {
            for names in [["a_util.rs", "program.rs"], ["program.rs", "a_util.rs"]] {
                let texts: Vec<String> = names
                    .iter()
                    .map(|n| {
                        if *n == "a_util.rs" {
                            "pub fn noop() {}\n".to_string()
                        } else {
                            program.to_string()
                        }
                    })
                    .collect();
                let files: Vec<String> = names.iter().map(|n| n.to_string()).collect();
                assert_eq!(
                    pick_lib_root(&files, &texts),
                    Some("program.rs"),
                    "{program}"
                );
            }
        }
    }

    /// Text that only looks like a declaration does not declare anything: a `mod` in a comment or a string, a nested
    /// inline module's child (it loads `outer/a_util.rs`, not the sibling), or a crate path without a declaration.
    /// Each leaves two undeclared files, so there is no root.
    #[test]
    fn text_that_only_looks_like_a_declaration_declares_nothing() {
        let files = vec!["a_util.rs".to_string(), "program.rs".to_string()];
        for program in [
            "// mod a_util;\npub struct S;\n",
            "/* mod a_util; */\npub struct S;\n",
            "pub const DOC: &str = \"mod a_util;\";\n",
            "mod outer {\n    mod a_util;\n}\n",
            "use crate::a_util;\n",
            "#[path = \"../a_util.rs\"]\nmod a_util_up;\n",
        ] {
            let texts = vec!["pub fn noop() {}\n".to_string(), program.to_string()];
            assert_eq!(pick_lib_root(&files, &texts), None, "{program}");
        }
    }

    /// A file that is not valid Rust gives no root: the picker never guesses from a file it could not read.
    #[test]
    fn an_unreadable_file_gives_no_root() {
        let files = vec!["a_util.rs".to_string(), "program.rs".to_string()];
        let texts = vec!["pub fn noop( {\n".to_string(), "mod a_util;\n".to_string()];
        assert_eq!(pick_lib_root(&files, &texts), None);
    }

    #[test]
    fn no_root_when_declarations_do_not_single_one_out() {
        let files = vec!["a.rs".to_string(), "b.rs".to_string()];
        // two undeclared files: ambiguous, no pick by name
        assert_eq!(
            pick_lib_root(
                &files,
                &["pub fn a() {}\n".to_string(), "pub fn b() {}\n".to_string()]
            ),
            None
        );
        // each declares the other: no root
        assert_eq!(
            pick_lib_root(&files, &["mod b;\n".to_string(), "mod a;\n".to_string()]),
            None
        );
    }
}
