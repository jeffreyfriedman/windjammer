Acceptance cases for `wj version`, `wj doctor`, `wj install-dev`, `wj cache warm` (tests/promise_registry_test.rs).
`{bin_dir}` is the directory of the installed wj under test, `{root}` the compiler checkout.
Healthy-machine environment used below: the installed wj alone on PATH, a clock before its commit date (so it can
never be "stale"), and an existing shared cache root.
