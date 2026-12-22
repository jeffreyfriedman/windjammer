//! Query on the IR cutover switches that the config tests in `tests/` use and no `wj` command calls (declared in
//! docs/MODULE_MAP.toml `[library_api]`); defined here so the dead-capability gate exempts exactly this and nothing else in
//! `ir_cutover_config.rs`.

use super::ir_cutover_config::IrCutoverConfig;

impl IrCutoverConfig {
    pub fn all_enabled(&self) -> bool {
        self.ownership
            && self.clones
            && self.param_types
            && self.str_ref
            && self.call_sites
            && self.locals
    }
}
