//! Entry point the shader tests use and no `wj` command calls (declared in docs/MODULE_MAP.toml `[library_api]`);
//! defined here so the dead-capability gate exempts exactly this and nothing else in `mod.rs`.

use super::{check, emit_wgsl, parse};

/// Transpile WJSL source to WGSL: `parse` -> `check` -> `emit_wgsl`.
pub fn transpile_wjsl(source: &str) -> Result<String, anyhow::Error> {
    let ast = parse(source)?;
    check(&ast, source)?;
    emit_wgsl(ast, source)
}
