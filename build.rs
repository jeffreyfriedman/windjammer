#[path = "build_support/content_key.rs"]
mod content_key;
#[path = "build_support/build_key.rs"]
mod build_key;
#[path = "build_support/stable_build.rs"]
mod stable_build;
#[path = "build_support/test_modules.rs"]
mod test_modules;
#[allow(dead_code)] // `under_watched` is for the gates
#[path = "build_support/watched.rs"]
mod watched;

/// Auto-generate the consolidated test module list from every test file under `tests/`.
///
/// Consolidating into a single binary eliminates ~800 separate link operations,
/// reducing full test suite time from 14+ minutes to 2-3 minutes. Adding a new
/// test file to `tests/` is all that's needed — no manual registration. The discovery
/// rule (top-level files, sub-directory files with `#[test]`, excluded dirs, name
/// collisions) lives in `build_support/test_modules.rs`.
fn generate_test_all_rs() {
    use std::path::Path;

    let tests_dir = Path::new("tests");
    if !tests_dir.is_dir() {
        return;
    }

    let modules = match test_modules::discover_test_modules(tests_dir) {
        Ok(modules) => modules,
        Err(message) => panic!("tests/ discovery failed: {message}"),
    };

    let out_dir = std::env::var("OUT_DIR").unwrap_or_else(|_| "target".to_string());
    let generated_path = Path::new(&out_dir).join("all_tests_generated.rs");

    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    let content = match test_modules::render_all_tests(Path::new(&manifest_dir), &modules) {
        Ok(content) => content,
        Err(message) => panic!("tests/all.rs list: {message}"),
    };
    // The same check `tests/all.rs` repeats at compile time against whatever list is in OUT_DIR then.
    if let Err(message) = test_modules::validate_generated_list(&content, Path::new(&manifest_dir)) {
        panic!("tests/all.rs list: {message}");
    }

    // tests/common/test_utils.rs is watched through `watched::BUILD_SCRIPT`.
    for module in &modules {
        println!("cargo:rerun-if-changed=tests/{}", module.rel_path);
    }

    stable_build::write_if_changed(&generated_path, &content).expect("write generated all_tests_generated.rs");
}

/// Emit `$OUT_DIR/embedded_assets_generated.rs`: byte tables for the runtime assets
/// (`std/`, `stdlib_meta/`, `crates/windjammer-runtime/`) so an installed `wj` never
/// reads them from a source checkout. See `src/embedded_assets.rs`.
fn generate_embedded_assets() {
    use std::fs;
    use std::path::Path;

    fn walk(dir: &Path, base: &Path, out: &mut Vec<(String, String)>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            if p.is_dir() {
                walk(&p, base, out);
            } else {
                let rel = p
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push((rel, p.to_string_lossy().replace('\\', "/")));
            }
        }
    }

    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    let manifest = Path::new(&manifest);
    let mut code = String::new();
    // Watched in `main` through `watched::EMBEDDED_ASSETS`.
    for &(name, dir, roots) in watched::EMBEDDED_ASSETS {
        let base = manifest.join(dir);
        let mut files = Vec::new();
        for r in roots {
            let p = base.join(r);
            if p.is_dir() {
                walk(&p, &base, &mut files);
            } else if p.is_file() {
                files.push((r.to_string(), p.to_string_lossy().replace('\\', "/")));
            }
        }
        code.push_str(&format!("pub static {name}: &[(&str, &[u8])] = &[\n"));
        let hashed = files.clone();
        for (rel, abs) in files {
            code.push_str(&format!("    ({rel:?}, include_bytes!({abs:?})),\n"));
        }
        code.push_str("];\n");
        // Content hash computed at build time (FNV-1a over paths + bytes): keys the cache dir.
        let mut h: u64 = 0xcbf29ce484222325;
        for (rel, abs) in &hashed {
            for b in rel
                .bytes()
                .chain([0u8])
                .chain(fs::read(abs).unwrap_or_default())
            {
                h ^= b as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
        }
        code.push_str(&format!("pub const {name}_HASH: u64 = {h};\n"));
    }
    let out_dir = std::env::var("OUT_DIR").unwrap_or_else(|_| "target".to_string());
    // Only when the table changed: the library `include!`s this file, so a newer mtime alone recompiles it.
    stable_build::write_if_changed(&Path::new(&out_dir).join("embedded_assets_generated.rs"), &code)
        .expect("write embedded assets table");
}

/// Toolchain identity (`wj --version`, `wj doctor`): the content keys, profile and build date; a commit only when
/// the build passes one. No git query and no `.git` path is watched: a commit, checkout or `git status` never reruns
/// this script, so a no-op rebuild after a commit is Fresh. Release/CI builds may set `WJ_GIT_HASH` (and
/// `WJ_GIT_TS`, unix seconds) in the environment to stamp a commit; they are read only when set.
/// The wall-clock build date is read by `toolchain::identity` for `--version` alone (gate:
/// tests/toolchain_identity_test.rs); it is kept in OUT_DIR so it only changes when the build key does.
fn emit_toolchain_identity() {
    use std::fs;
    use std::path::Path;
    for var in ["WJ_GIT_HASH", "WJ_GIT_TS"] {
        println!("cargo:rerun-if-env-changed={var}");
    }
    let hash = std::env::var("WJ_GIT_HASH").ok().filter(|h| !h.trim().is_empty()).unwrap_or_else(|| "unknown".into());
    let commit_ts: i64 = std::env::var("WJ_GIT_TS").ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    let profile = std::env::var("PROFILE").unwrap_or_else(|_| "unknown".into());
    let (key, inputs) = build_content_key();
    let stamp = Path::new(&std::env::var("OUT_DIR").unwrap_or_else(|_| "target".into())).join("toolchain_identity.stamp");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let build_ts: i64 = match fs::read_to_string(&stamp).ok().and_then(|s| {
        let (k, t) = s.split_once('\n')?;
        (k == key).then(|| t.trim().parse().ok()).flatten()
    }) {
        Some(t) => t,
        None => {
            let _ = fs::write(&stamp, format!("{key}\n{now}\n"));
            now
        }
    };
    // The compiler's identity for every cache: a digest of all build inputs (content only: no git state, no path, no
    // clock; build_support/content_key.rs). A copy of the binary, another checkout or a touched file keeps it.
    println!("cargo:rustc-env=WJ_BUILD_KEY={key}");
    // The sources alone (no toolchain): what `wj --version` shows and what the staleness check compares with a checkout.
    println!("cargo:rustc-env=WJ_INPUTS_KEY={inputs}");
    println!("cargo:rustc-env=WJ_GIT_HASH={hash}");
    println!("cargo:rustc-env=WJ_GIT_TS={commit_ts}");
    println!("cargo:rustc-env=WJ_BUILD_PROFILE={profile}");
    println!("cargo:rustc-env=WJ_BUILD_TS={build_ts}");
}

/// [`build_key::content_key`] of this build (the manifest tree, the compiler (`rustc -vV`), target, profile and
/// enabled features) and the inputs key of the tree alone. Watches exactly the content inputs.
fn build_content_key() -> (String, String) {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".into());
    for rel in content_key::INPUTS {
        println!("cargo:rerun-if-changed={rel}");
    }
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let version = std::process::Command::new(rustc)
        .arg("-vV")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let env = |k: &str| std::env::var(k).unwrap_or_default();
    let features: Vec<String> = std::env::vars().filter_map(|(k, _)| k.strip_prefix("CARGO_FEATURE_").map(str::to_string)).collect();
    let root = std::path::Path::new(&manifest);
    (build_key::content_key(root, &version, &env("TARGET"), &env("PROFILE"), &features), content_key::inputs_key(root))
}

/// macOS on Apple silicon: link `wj` with chained fixups, so dyld applies the binary's pointer fixups page by page as
/// it maps them instead of rebasing every pointer before `main` (4.3M of the 27.5M instructions `wj -V` retired; the
/// interpreter's startup ladder, ADR-0038 P2). Only the `wj` binary is linked differently: no dependency is rebuilt.
fn link_wj_with_chained_fixups() {
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if os == "macos" && arch == "aarch64" {
        println!("cargo:rustc-link-arg-bin=wj=-Wl,-fixup_chains");
    }
}

/// Emit `$OUT_DIR/docs_sources_generated.rs`: the sources of the `wj docs` index (`docs/agent/*.md`,
/// `examples/verified/*.wj`, `agent_index/builtins.txt`; std is already in `embedded_assets`), so every build searches the
/// same index in every directory and never reads a checkout or a generated file (`src/agent_index/docs_search.rs`).
/// Only tracked paths are watched, and nothing gitignored or generated may live under them: cargo treats a missing
/// rerun-if-changed path as always stale, and checks a watched directory recursively (gates:
/// tests/build_rerun_stability_test.rs). The table is written only when it changes, so a rerun alone never recompiles
/// the library.
fn embed_docs_sources() {
    use std::path::Path;
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    let root = Path::new(&manifest);
    let lit = |p: &Path| p.to_string_lossy().replace('\\', "/");
    let mut code = String::new();
    // Watched in `main` through `watched::DOCS_SOURCES` and `watched::DOCS_BUILTINS`.
    for &(name, dir, ext) in watched::DOCS_SOURCES {
        let mut files: Vec<_> = std::fs::read_dir(root.join(dir))
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|x| x == ext))
                    .collect()
            })
            .unwrap_or_default();
        files.sort();
        code.push_str(&format!("pub static {name}: &[(&str, &str)] = &[\n"));
        for p in files {
            let file = p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            code.push_str(&format!("    ({file:?}, include_str!({:?})),\n", lit(&p)));
        }
        code.push_str("];\n");
    }
    code.push_str(&format!(
        "pub static BUILTINS: &str = include_str!({:?});\n",
        lit(&root.join(watched::DOCS_BUILTINS))
    ));
    let out = std::env::var("OUT_DIR").unwrap_or_else(|_| "target".to_string());
    stable_build::write_if_changed(&Path::new(&out).join("docs_sources_generated.rs"), &code)
        .expect("write embedded docs sources");
}

fn main() {
    // Every watched path is in build_support/watched.rs (the content-key inputs are watched in
    // `build_content_key`), so the gates can check that nothing gitignored or generated lies under one.
    for path in watched::paths() {
        println!("cargo:rerun-if-changed={path}");
    }
    emit_toolchain_identity();
    generate_embedded_assets();
    embed_docs_sources();
    // Not `tests` as a whole: cargo scans a watched directory recursively, and the test suite writes files
    // into it (tests/generated, per-project .wj-cache dirs, fixture scratch files), so every test run made
    // the next build dirty and recompiled the library. Only the discovered test modules are watched (in
    // `generate_test_all_rs`); a test file added later is caught by tests/build_rerun_stability_test.rs.
    println!("cargo::rustc-check-cfg=cfg(tarpaulin)");
    link_wj_with_chained_fixups();

    generate_test_all_rs();

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();

    if target_os == "windows" {
        let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
        let profile = std::env::var("PROFILE").unwrap_or_default();
        let crate_name = std::env::var("CARGO_PKG_NAME").unwrap_or_default();

        // 64MB stack - if this doesn't work, problem is structural
        let stack_size = 67108864;

        eprintln!("========================================");
        eprintln!("BUILD SCRIPT: Setting Windows stack size");
        eprintln!("  Package: {}", crate_name);
        eprintln!("  Profile: {}", profile);
        eprintln!("  Stack: {}MB", stack_size / 1048576);
        eprintln!("========================================");

        match target_env.as_str() {
            "msvc" => {
                println!("cargo:rustc-link-arg=/STACK:{}", stack_size);
                println!("cargo:rustc-link-arg=/DEBUG"); // Include debug info
            }
            "gnu" => {
                println!("cargo:rustc-link-arg=-Wl,--stack,{}", stack_size);
            }
            _ => {
                eprintln!("Warning: Unknown target environment: {}", target_env);
            }
        }
    }
}
