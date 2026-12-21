//! Promise registry gate support (docs/testing/INVARIANTS.md, "Promise registry").
//! The including test file must also declare `mod installed_sandbox;` (common/installed_sandbox.rs).

#[allow(dead_code)] // the shared registry loader (build.rs, tools/docs_truth): each user takes a part
#[path = "../../../build_support/fragments.rs"]
pub mod fragments;
pub mod model;
pub mod runner;
