# GPU offload corpus (rung A0, gate O1/O2)

Each program puts the loop under test in `main`, right below a `// expect: VERDICT` line. A run with
`WJ_JIT_DEBUG=1 WJ_JIT_LOOP_HOT=0 WJ_JIT_INLINE_STEP=1` must print, for the loop on the next line,
`[gpu] loop <file>:<line> -> VERDICT...`. Programs named `*_f64.wj` under `eligible/` run with `WJ_GPU_DEVICE=f64`
(a device with native f64); every other program runs on a device without it. Driven by `tests/gpu_offload_a0_test.rs`.
