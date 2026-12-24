- **Faster `wj run`** (ADR-0020): the resolved engine is the default interpreter engine (closures over slot-indexed
  locals, unboxed integers, inline caches; constructs it does not lower run in the tree walker inside the compiled
  function), and hot integer functions are compiled to machine code by Cranelift. `fib(30)` runs about 37x and a
  5M-iteration loop about 12x faster than in the tree walker. `--engine walker` selects the reference engine;
  `--no-jit` / `WJ_JIT=0` keeps the resolved engine without machine code. `scripts/interp_compare.sh` compares the
  `bench/interp` kernels with the generated Rust, Python and Node.
