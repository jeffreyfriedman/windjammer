//! Registry queries the parity gates in `tests/` use and no `wj` command calls (declared in docs/MODULE_MAP.toml
//! `[library_api]`); defined here so the dead-capability gate exempts exactly these and nothing else in `mod.rs`.

use super::*;

impl Registry {
    /// Every method name the interpreter implements (builtin kinds and host-object methods), sorted and deduplicated.
    /// The method-parity gate (`tests/interpreter_method_parity_test.rs`) holds each one against the surface table.
    pub fn method_names(&self) -> Vec<&'static str> {
        let mut v: Vec<&'static str> = self.methods.keys().map(|(_, n)| *n).collect();
        v.extend(self.natives.values().flat_map(|m| m.keys().copied()));
        v.sort_unstable();
        v.dedup();
        v
    }
    /// The methods registered for exactly this kind of receiver (not the ones it reaches through `Kind::Any` or the
    /// iterator fall-through), sorted, with whether each changes its receiver. The std lowering table's interpreter
    /// parity gate (`tests/std_lowering_table_test.rs`) holds them against the declarations.
    pub fn methods_of(&self, k: Kind) -> Vec<(&'static str, bool)> {
        let mut v: Vec<(&'static str, bool)> = self
            .methods
            .iter()
            .filter(|((kind, _), _)| *kind == k)
            .map(|((_, n), m)| (*n, !matches!(m, MethodImpl::Pure(_))))
            .collect();
        v.sort_unstable();
        v
    }
}
