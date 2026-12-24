- **Packages that link through `path = "../pkg/build"`**: the interpreter loads the Windjammer package `../pkg` (and its own
  dependencies; `crate::` names the package's root), so apps interpret and `wj run` no longer falls back to cargo; `wj build` and
  `wj test` build such a dependency first, in any directory order. Interpreter: `use` inside function bodies, `use std::m::*`,
  module re-exports of child items, `std::thread::spawn(..)` paths, `mime.APPLICATION_JSON`-style constants, and the runtime's
  `encoding`, `regex`, `path`, `sync`, `math` functions; the std/interpreter agreement gate checks the registry, qualified forms
  and the runtime's public surface. Compiled: imported functions shadow same-named intrinsics (`use std::log::*` then
  `debug(x)`), runtime-module calls follow the runtime signature (`http.get(req.url)`), owned handles forwarded through generic
  wrappers stay owned, unused empty collections default to unit element types, `std::process::pid`.
