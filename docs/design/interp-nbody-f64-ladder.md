---
status: current
last_verified: 6d8565486439
---
# nbody (f64) ladder: profile and rungs

Row: `bench/interp/scaling/gen/1x/nbody.wj`, cold callgrind Ir, resolved engine with the Cranelift JIT. The struct-local
rung (`let b = bodies[i]`, branch perf-interp-n1) belongs to the N1 job and is not repeated here.

## Profile (base 6d8565486, cold 1x: 460.3M Ir; nbodyf32 477.1M)
nbody 10x is 1,792.9M, so the marginal cost is about 7,400 Ir per step and the 1x run is about 68% fixed cost.
Fixed cost, largest first: frontend about 129M; Cranelift compile about 133M (4 `define_function` calls: the function
unit about 53M, three loop units about 79M); malloc/free about 60M. Steady cost per step: machine code about 2,000;
`row_build` 1,229; classify/`unit_for` 660; frame and parameter setup about 700; drops/clones about 1,000. About 75% of
the steady cost is per-call entry overhead, not arithmetic. nbodyf32 has the identical shape (f32units 4).
Before this note the loops at lines 17, 19 and 38 were each compiled as loop units, and then the whole function again as
the function unit; the step loop in `main` is refused (it runs closures), so `advance` is entered once per step.

## Ladder
| Rung | Ir saved at nbody 1x | Soundness obligation | Size | Risk | Verdict |
|---|---|---|---|---|---|
| F1 loop units defer to the function unit | 88M measured (19%); nbodyf32 162M (34%) | only the time of compilation changes | 40 lines | low | GO, done ([loopdefer.md](interp-soundness/loopdefer.md)) |
| Cranelift verifier off | 45M (10%) measured with an experiment build | none: a verifier error today makes `compile` refuse the unit gracefully | 1 line | removes a runtime fallback | NO-GO, owner decision |
| `opt_level = none` | 40M (9%) at 1x, but about +150 Ir/step steady, so a net loss from about 100x | none | 1 line | steady regression | NO-GO |
| regalloc `single_pass` | 0 on nbody, 85M on nbodyf32 | none | 1 line | worse code for hot loops | record |
| `row_build` fill micro-optimizations | about 1% | per-cell guards unchanged | medium | low | below the 3% bar |
| classify/entry diet | about 2% at 1x | guard order | medium | medium | below the 3% bar |
| L2/L3 (step loop as a unit, native call or inlining) | about 75% of steady Ir | large | large | high | recorded in [interp-nbody-ladder.md](interp-nbody-ladder.md) |
| N1 struct locals | not measured here | N1's note | n/a | n/a | N1 job |

Method: Ir per rung from callgrind inclusive costs, or from an experiment build with the one setting changed; the 10x row
separates fixed from per-step cost.

## Effect of F1 (cold 1x Ir, base to F1)
nbody 460.3M to 372.1M; nbodyf32 477.1M to 315.0M; ecsf32, structs, closures, fib30, loop5m, sieve, strings and vecpass
within 0.2%. hashmap moves from 160.5M to 162.3M (+1.1%) with `loopdefer` 0 on that row: the differing functions are
`KMap::make_mut`, `map_insert` and `Clone::clone` (inlining decisions after the struct layout of `Reg` and `OsrSite`
changed), not the deferral.
