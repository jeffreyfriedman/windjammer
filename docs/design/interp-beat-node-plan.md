---
status: draft
last_verified: 2f56356bd4ac
---
# Beat-Node plan for the f32 and struct kernels

> **Plan: nothing here is implemented.** It orders four approved steps (N1a, N1, F1, F2) and says, per step, what
> changes, what it should cost per unit of work before and after, how it is gated, and what it does to the two kernels
> that lose worst to Node. Measured numbers are quoted from pc-results measurement files, named at each use. Every
> number marked *estimate* is derived on this page from those measurements with the arithmetic shown. It is not a
> measurement. Companion designs: [interp-struct-loops-nested.md](interp-struct-loops-nested.md) (N1-N4),
> `interp-f32-units.md` (F1-F6, branch `design-f32-units`), `interp-nbody-ladder.md` (branch `design-nbody-ladder`),
> `interp-inline-callee.md` (branch `design-inline-callee`).

## 0. Where the matrix stands, and the one-screen answer

Source for all matrix numbers: `findings/interp-node-matrix-2026-11-25/compare-node.txt` (scaling table, row at 100x,
column "total res/node": resolved total time divided by Node total time, Node total includes its own startup).

| kernel (100x) | resolved total | node total | total res/node |
|---|---|---|---|
| nbodyf32 | 11.06 s | 0.1336 s | 82.78x |
| ecsf32 | 3.404 s | 0.05259 s | 64.72x |
| nbody (f64) | 0.7799 s | 0.1605 s | 4.86x |
| strings | 1.544 s | 0.2754 s | 5.61x |
| loop5m | 0.1021 s | 0.1057 s | 0.97x |

**The answer in four lines.**
1. The approved order N1a -> N1 -> F1 -> F2 takes **nbodyf32 from 82.8x to roughly 1.3-1.8x node** (*estimate*, section 3).
   It does not beat Node by itself. The nbody ladder (L1-L3 of `interp-nbody-ladder.md`) is the step that crosses 1.0x.
2. The same four steps leave **ecsf32 where it is** (*estimate*: under 5% change). ecsf32 needs `for mut p in v` (N4),
   nested row paths (N3) and a `for p in v` read loop (N2), none of which are in the approved prefix (section 4).
3. N1 (`let p = v[i]`) moves no kernel of the matrix. Its value is that N2-N4 bind their element variable with it.
4. After F2, the kernels still slower than Node are nbodyf32, ecsf32, nbody and strings (section 6).

## 1. How per-unit Ir is derived (the conversion used throughout)

Ir is instructions retired under callgrind. Wall time is converted with the ratio measured in
`interp-nbody-ladder.md` section 2: **0.084-0.092 ns per Ir** (that page derives it from 1.893 s over 1.2M steps at
17,136 Ir/step, and from the marginal run at 0.084). It holds for interpreter-heavy profiles. For float-bound native
code it is unmeasured (that page's item E1 measures it). Every Ir figure below that comes from a wall time is therefore
an *estimate* with a plus or minus 10% band from this ratio alone, and the real error is larger if float-bound code
runs at a higher ns per Ir.

**Budget rule for "beats Node" at 100x:** steady work must fit in `0.9 * (node total) - (our startup)`. Our startup is
0.0022 s (`compare-node.txt`, kernel `startup`, resolved column). Node total is the scaling table value.

| kernel | node total | steady budget | units of work | budget per unit | in Ir per unit (*estimate*) |
|---|---|---|---|---|---|
| nbodyf32 | 0.1336 s | 0.9 x 0.1336 - 0.0022 = 0.118 s | 250,000 steps (`sizes.toml [nbodyf32.100x]`) | 0.47 us per step | 5.1-5.6k Ir per step |
| ecsf32 | 0.05259 s | 0.9 x 0.05259 - 0.0022 = 0.0451 s | 1000 entities x 1500 frames = 1.5M entity-frames (`gen/100x/ecsf32.wj`) | 30 ns per entity-frame | 330-360 Ir per entity-frame |
| nbody (f64) | 0.1605 s | 0.9 x 0.1605 - 0.0022 = 0.142 s | 1.2M steps (`sizes.toml [nbody.100x]`) | 118 ns per step | 1.3-1.4k Ir per step |

**Where the kernels are today (*estimate*, same conversion).**
- nbodyf32: 11.06 s / 250,000 = 44.2 us per step, about **480-530k Ir per step**, about 48-53k per body pair (10 pairs per
  step). This matches the measured 25,257 Ir per refused f32 update of the hand-inlined shape
  (`findings/interp-e1-e6-game-shapes.md`, E3(a) row a6): a pair updates two bodies.
- ecsf32: 3.398 s steady / 1.5M = 2,265 ns per entity-frame, about **24.6-27.0k Ir per entity-frame**. That is again the
  order of the measured 25,257 Ir per refused f32 update (row a6). The kernel is refused for the width and for the nested
  field, so it pays the closure-engine place machinery per update.
- nbody (f64): 0.7745 s / 1.2M = 0.645 us per step, about **7.0-7.7k Ir per step**.

## 2. The steps, one table

Soundness note and mutants are required for every step (rule 2 and 3 of `interp-soundness/README.md`): the note lands in
the same branch as the code, with a README row, and each mutant must make a named test fail.

| step | what changes (files, functions) | Ir per unit BEFORE -> AFTER and derivation | gate | soundness note | mutants |
|---|---|---|---|---|---|
| **N1a** unboxed builtin collections | `resolved/method.rs` `method_call_generic` (line 65: the unconditional `cx.need_box(s)`), `resolved/compile.rs` (`collections`, `note_collection`, `builtin_collection`: widen from map/set to `Vec` and declared/inferred type), `resolved/forloop.rs:48` (`boxed_ident` bail-out then stays false for these locals) | Not a per-iteration Ir change. Unit of work: one execution of a `for` over a collection that the function also calls a method on. BEFORE: the whole `for` runs in the walker, island counter 51 on probe `n2b` and 52 on `v2` (`findings/interp-n0-audits.md` section 2.2 rows 1-2). AFTER: 2 (the baseline of setup and `println`) | island counter 51 -> 2 on `n2b`, 52 -> 2 on `v2`; `engine_parity` and `compiled_agreement` green on the new programs; mutant `n1a_rebox` fails. **Stop if** any parity program differs from the walker, or if a program that boxed correctly before now loses a write (section 3.1) | a soundness note (n1a-unboxed-collections, to be written in the same branch) | `n1a_rebox`, `n1a_copy_push`, `n1a_closure_nobox`, `n1a_refret_nobox` (section 3.1.4) |
| **N1** `let p = v[i]` copy | `jit/lower_struct.rs` (`struct_valued`, `vexpr`, `bind_struct`), `jit/rows.rs` (`bool` fields), `jit/lower_rows.rs` (whole-element store `v[i] = p`). Design: `interp-struct-loops-nested.md` section 3 | probe "`while` + `let p = v[i]`, then read fields": **3,596 -> about 60 Ir per iteration**. Derivation: BEFORE is measured (`findings/interp-e1-e6-game-shapes.md`, probe table); AFTER is the measured native `v[i].x` probe (61 Ir per iteration, same table), because the copy is K row loads into machine variables | at most **100** Ir per iteration (*assumed* budget in the design), counter `rowlet` fires, parity programs and mutants green. **Stop if above 150** Ir per iteration: profile before N2 | a soundness note (n1-let-index-copy, to be written in the same branch) | `rowlet_borrow` (bind by reference instead of copy: a later store to `v[i]` leaks into `p`), `rowlet_nostore` (drop the write-back of `v[i] = p`) |
| **F1** f32 scalars | `jit/kinds.rs` (`ty_of`, `ty_is`, `from_code(102)`), `jit/lower_expr.rs` (`flt`, `literal`, `coerce`, `retag`, `cast`, `method`), `Val.rounded`. Design: `interp-f32-units.md` section 6 | probe p10 (scalar f32 loop): **858 -> about 20 Ir per iteration**, plus conversions. BEFORE measured 858, f64 twin about 20 (`interp-e1-e6-game-shapes.md`, probe table and E6). AFTER is the f64 figure plus up to 6 conversions per binary op (carrier design, section 3.2 of the f32 design). *estimate* for a 3-op body: 20 + 3 x about 4 = 30-40 | at most **60** Ir per iteration (*assumed* budget in the f32 design) on p10; bit-exact against the walker on the oracle inputs. **Stop if above 60**: profile before F2 | `docs/design/interp-soundness/f32-scalars.md` | `f32noround`, `f32endround`, `f32litcmp`, `f32nearest`, `f32operand`, `f32nofold` (f32 design section 6) |
| **F2** flat f32 struct fields | `jit/rows.rs` (`row_field`), `jit/lower_rows.rs` (`row_store_ok`), `jit/rt.rs` helpers (`field_get`, `index_field_get` with code 102), f32 fields in `Class::Value` locals | E3(a) row a6 (flat, hand-inlined, f32 update): **25,257 -> about 258 Ir per update**. BEFORE measured (row a6); AFTER is the f64 twin's measured 258 (`interp-e1-e6-game-shapes.md`, E3(a) table). For nbodyf32, section 3 | row a6 at most 2x the f64 twin (**stop if above 516**). Matrix: nbodyf32 100x total res/node below 2.5x (*estimate* band, section 3), the gate on the matrix row is a bound not a target | `docs/design/interp-soundness/f32-rows.md` | `f32rowwidth`, `f32rowlit` (f32 design section 6) |

The two f32 steps depend on N1 only through N2-N4. N1a, N1 and F1 are independent of each other and may land in
parallel. F2 needs F1 (`ty_of` admits F32 first). Nothing in this table needs the others to land first for its own gate.

## 3. N1a in detail (the soundness note must say this)

### 3.1 What it changes, and why it stays correct

**Today.** `method_call_generic` calls `cx.need_box(s)` for every method call whose receiver is a bare local
(`resolved/method.rs:65`), before any other check. `need_box` (`compile.rs:134`) queues the slot and the function is
compiled again with the slot boxed: the slot in `rstack` then holds a `Value::Ref` over a walker slot
(`Slot = Rc<RefCell<Value>>`). The method call reads `Value::Ref(boxed)`, takes `boxed.slot` and runs the builtin with
`Place::of_slot(slot)` as the place, so a mutating builtin writes through the walker slot. The only consumer of the
receiver's box in the closure engine is that path (`Recv::Local` in `method.rs`).

**The decision rule.** A method call on a local `s` does not box `s` when the receiver's **type** is a builtin
collection: `Vec`, `HashMap`, `BTreeMap`, `HashSet`, `BTreeSet` (today's `note_collection` covers the last four, by
declared type, and only when no user struct or enum of that name exists). The type comes from, in order: a `let`
annotation; the initializer being `vec![..]`, `Vec::new()`, `Vec::with_capacity(..)`; a call to a function whose
declared return type is one of these; a by-value parameter of that type. A local whose type cannot be established this
way is boxed as today (fail closed). The rule never looks at the method name.

**Why an unboxed builtin collection stays correct when a method mutates it.** A mutating builtin reaches the body
through the single funnel `vec_mut`/`body_mut` (`builtins/seq.rs:23`, `Rc::make_mut`; row C1 of the writer audit in
`findings/interp-n0-audits.md` section 1.1, the same table covers the map funnel C6 and the arena rows C2-C4). That
funnel takes `&mut Value` of the receiver. An unboxed local's `rstack` entry holds the `Value::Vec(Rc<VecBody>)` itself,
so the funnel gets `&mut it.rstack[b + s]` and `make_mut` either mutates the unique body in place or copies the shared
one and stores the copy back into the same slot. The write lands in the local's own slot, which is exactly what a read
of the local sees next. No second copy of the value exists, so there is nothing to write back. This is the same
argument the unboxed typed locals already rely on for their own stores (`compile.rs:733`: "plain and typed locals have
their own stores").

**What still needs a box.** The box exists to give a *place* to code that holds a reference to the local, not to give
mutation an address. Each consumer of a box, found by `grep need_box|is_boxed|boxed_ident`, and what it assumes:

| consumer | file:line | assumes the local is boxed because | stays boxed under N1a? |
|---|---|---|---|
| closure capture | `resolved/closure.rs:58` (`create`), 111, 171, 214 | the closure environment must share the variable by reference: a push in the closure must be visible outside, and the reverse | **yes**: every free local of a closure body is boxed (the capture rule is by use in the body, not by type) |
| walker island naming the local | `resolved/island.rs:37` (`Island::new`) | the walker reads and writes locals through walker slots | **yes**: an island that names the local boxes it. A `for` over a boxed local is then an island, which is the case N1a does not remove |
| place assignment `v[i].x = ..` and `v[i] = ..` | `resolved/place.rs:68` (`prepare`), `place.rs:105` (`assign`), `PlaceEnv::var` returns `None` unless the slot holds `Value::Ref` | `resolve_place_in` resolves a variable to a walker `Slot` | **yes, a second boxing source that N1a does NOT remove** (section 3.3) |
| `&mut v` passed to a call, and method receivers with place arguments for a user method | `resolved/method.rs:73-95` (`fallback` island), `Expression::Unary { op: MutRef }` early return at `method.rs:57` | the callee mutates through a reference to the caller's variable | **yes**: such a call is an island that names the local; and a call with a `&mut` argument returns before the receiver code is reached |
| rebinding to a raw reference | `resolved/compile.rs:739` (`v.is_raw()` then `need_box(slot)`) | the local may hold a guard or `&mut` place | **yes**, by the existing rule, unrelated to the receiver |
| `defer` and `use` bodies | `compile.rs:679-683` (statement lists cannot hold them) | the deferred body runs later in the walker | **yes**: naming the local in a deferred body is an island |
| a `&mut Vec<T>` parameter, or a `Vec` reached behind a reference | parameter prologue `compile.rs:279`, `boxed_ident` readers `compile.rs:396,468,706,733,745`, `forloop.rs:48` | the slot holds `Value::Ref`, a reference to the caller's place | **yes**: the rule is by the receiver's declared type, and `&mut Vec<T>` is a reference type, not the builtin collection |
| builtins that return a reference into the receiver (`get_mut`, `iter_mut`, `first_mut`, `last_mut`, `entry`) | `builtins/*` result is `Value::Ref` to a place inside the receiver | the result must point at an addressable slot that outlives the call | **yes, decided by the builtin's signature, not its name**: a builtin whose declared result is `&mut` into the receiver registers `returns_place`; calls to it box the receiver. Without that flag the call is refused for N1a (the receiver is boxed). The soundness note lists every builtin with the flag and a test asserts the list equals the set of builtins that return `Value::Ref` |

So an N1a-unboxed local is one for which **every** use in the function is: a plain read, a plain assignment, a method
call that mutates or reads in place and returns a value (not a reference to the receiver), an index read, or a native
index store handled by a unit. Any other use boxes it, as today.

**Compile-time mechanics.** `method_call_generic` gets a second receiver form `Recv::Slot(s)` next to `Recv::Local(s)`:
read `it.rstack[b + s]` directly, run the builtin with `&mut` on it, no `Place`. The decision is made once per call
site: `need_box(s)` is called only when `builtin_collection(s)` is false, or the method is a `returns_place` builtin, or
the argument list has a `&mut` argument. Because `need_box` is a monotone "compile again" request, a later use that
needs the box (a closure created after the call) still re-boxes the slot and recompiles the whole function, so the
order of uses inside the function does not matter.

**Mutants (each must fail a named test).**
- `n1a_rebox`: restore the unconditional `need_box` at `method.rs:65`. The island counter assertion fails (51 stays 51).
- `n1a_copy_push`: run the mutating builtin on a clone of the slot's value and drop it. Every parity program that pushes
  then reads fails.
- `n1a_closure_nobox`: skip the box at `closure.rs:58` for a collection-typed local. The closure-pushes-then-outer-reads
  parity program fails (the push is invisible outside).
- `n1a_refret_nobox`: do not box on a `returns_place` builtin. The `get_mut`-then-write program fails.

**Parity programs** (`tests/engine_parity/`, run by both engines and with `WJ_JIT_LOOP_HOT=0`): push then `for` over the
same vector; `for` after `is_empty()` on an immutable local; map and set receivers; a vector whose element type is a
struct with a user method named like a builtin (`len`); a user struct named `Vec` (must still box); a closure that
captures and pushes; a `&mut v` call then a push; a `defer` that pushes; `get_mut` then write; a shadowed local with the
same name; a loop that pushes while iterating a clone.

### 3.2 Gate in numbers

Counter `[fallback] island` on the two verified shapes (`findings/interp-n0-audits.md`, section 2.2): `n2b` 51 -> 2 and
`v2` 52 -> 2, where 2 is the baseline of setup and `println`. Both are measured today; the AFTER value is the
baseline the audit measured for the unboxed shapes v1 and n2i (island 2). `engine_parity` and `compiled_agreement`
green. The counter assertion goes in `tests/interpreter_fast_paths_test.rs` so the gate is not vacuous.

### 3.3 What N1a does not fix (stated so the gate is not read as more than it is)

- **The place-assignment boxing source (`place.rs:68`).** A function that does `v[i].x = ..` boxes `v` by
  `prepare`, with no method call involved. A `for` over such a `v` in the same function stays an island. nbodyf32's
  `advance` and ecsf32's `bounce` both write `bodies[j].vx` / `v[i].pos.x` through places. The audit probes (rows 1-2)
  do not include this shape, so the gate above does not cover it. Whether native units already bypass this boxing for
  `while` loops (nbody f64 runs native today) is not read here; for-in loops are what N2 adds. **Proposed follow-up
  N1a-b**: the same type-based rule for `place.rs:68`, which needs `PlaceEnv::var` to accept an unboxed slot. It is not
  part of the approved prefix and needs its own soundness note.
- Tuple patterns in `for` (audit row 10) and `for x in v.method()` (row 8) stay islands by code.

## 4. Effect on ecsf32 and nbodyf32, step by step (*estimates*)

The kernels: `bench/interp/scaling/templates/ecsf32.wj.tmpl` and `.../gen/100x/nbodyf32.wj`. Their shapes matter for
what each step can touch.
- ecsf32: `integrate` is `for p in mut v { p.pos.x += p.vel.x * dt ... }` (the **write-back form, N4**, nested
  `Vec2` fields, f32); `bounce` is a `while` over `v[i].pos.x`, `v[i].vel.x`, `v[i].hp` (**nested row path, N3**,
  f32); `main` ends with a read-only `for p in v` (N2). Per frame per entity: 2 nested updates plus 4 branches, up to 5
  nested stores and one `hp` multiply.
- nbodyf32: flat `Body` with seven f32 fields, `while` loops with `bodies[j].vx += ..` (flat `v[i].f`, F2), `bodies.len()`
  and `bodies.push(..)` calls on the local (the N1a trigger, but the loops are `while`, not `for`).

| after step | nbodyf32 100x total res/node (BEFORE 82.78x) | ecsf32 100x total res/node (BEFORE 64.72x) | reasoning |
|---|---|---|---|
| N1a | 82.8x, no change (*estimate*: within 2%) | 64.7x, no change | The loops of both kernels are not boxed-`for` islands that N1a removes: nbodyf32 has only `while` loops; ecsf32's `integrate` is the N4 form (an island for a different reason: audit row 5) and its final `for p in v` is read-only after a `make` that pushes in another function. N1a is an enabler for N2 |
| N1 | no change | no change | neither kernel contains `let p = v[i]` |
| F1 | **3.6-7.2x** (wide) | 64.7x, under 5% change | nbodyf32: the f32 arithmetic and f32 locals become native, but the field reads and writes of `bodies[j].vx` still go through helpers (row views admit f64 and i64 only until F2). Cost per access with a helper: unmeasured; assume 60-150 Ir (*estimate*). 243 accesses per step (`interp-nbody-ladder.md` section 3, same kernel shape) x 60-150 = 15-36k, plus about 5.3k machine code, plus conversions about 1k: 21-42k Ir per step = 1.9-3.8 us per step at 0.09 ns/Ir = 0.47-0.95 s over 250,000 steps, divided by node total 0.1336 s (with 0.0022 s startup) = 3.6-7.2x. ecsf32: nested paths are refused for every width (`interp-f32-units.md` section 1 item 8), so `bounce` and `integrate` stay closure-run |
| F2 | **1.3-1.8x** | 64.7x, no change | nbodyf32: flat f32 fields get row views, the same machine code as nbody f64. nbody f64 is measured at 0.7745 s steady for 1.2M steps = about 7.0-7.7k Ir per step (section 1). f32 carrier conversions add 10-40% (*estimate*, up to 6 conversions per op, fewer with `rounded` elision) = 7.7-10.8k Ir per step = 0.17-0.24 s over 250,000 steps; plus 0.0022 s startup; divided by 0.1336 s = about 1.3-1.8x. ecsf32 unchanged because the nested path is still refused |

**Uncertainty on F2.** The nbodyf32 estimate assumes the f64 profile (access cost, machine code, one helper per call)
transfers to f32 with only the conversion overhead. Two things could break that: float-bound code may run above
0.09 ns per Ir (the ladder's open item E1), and nbodyf32 in Node is 4x slower per step than nbody f64 in Node (0.41 us
vs 0.108 us per step, from the two scaling rows), so the Node denominator is easier here than for nbody f64. That is
the reason nbodyf32 can land at 1.3-1.8x while nbody f64 sits at 4.9x on today's engine: it is a ratio of a
similar-cost interpreter against a slower Node.

**Cumulative projection after the approved prefix (N1a, N1, F1, F2):** nbodyf32 about 1.3-1.8x node; ecsf32 about
64x; nbody f64 4.9x; strings 5.6x; loop5m 0.97x. The matrix then has four kernels slower than Node.

## 5. What it takes to beat Node on nbodyf32 and ecsf32 (*estimates*)

### 5.1 nbodyf32: the nbody ladder after F2

Budget: 5.1-5.6k Ir per step (section 1). After F2 the estimate is 7.7-10.8k. The gap is 1.4-2.1x. The ladder
(`interp-nbody-ladder.md`) projects 1,200-1,800 Ir per step for the f64 kernel at its L3 step, 1.0-1.7x node on the old
head. Applied to f32 with the conversion overhead of 10-40%: 1.3-2.5k Ir per step, which is 2-4x below the 5.1k budget.
So the ladder prefix **(S1 pure-function inline, S2 mutating callee on a struct local, S3 element-place callee, plus
hoisted rows)** is the next step, and with F2 under it nbodyf32 crosses Node (*estimate*; the ladder itself states about
70% confidence for its prefix on f64).

### 5.2 ecsf32: N2, N3, N4 on top of F2

Budget: 330-360 Ir per entity-frame (section 1). Today about 24.6-27.0k. The measured f64 flat native update is 258 Ir
(`interp-e1-e6-game-shapes.md` E3(a) row a6 f64 twin). One ecsf32 entity-frame is two such updates in two different
loops plus a four-branch clamp and one `hp` multiply, with nested (two-level) row addressing, which is two loads like a
flat access (`interp-struct-loops-nested.md` section 2.1). A rough build-up (*estimate*): integrate 2 nested
read-modify-writes at about 60-80 Ir each (flat access 17-28 Ir x 3 per update: `interp-nbody-ladder.md` section 4),
plus loop overhead 15-20 = 140-180; bounce 4 compares and up to 5 stores plus the `hp` update = 120-200. Total
**260-380 Ir per entity-frame**, so 0.04-0.057 s steady, 0.8-1.2x node total. It is a coin flip: the end state sits on
the budget. Levers that move it under: fusing the two loops into one pass over the entities (not designed here), and
hoisting the row base across the frame loop (the existing `hoist.rs`, `interp-soundness/hoist.md`).

Required steps, in order: **N1a** (so the loop over `v` is not a boxed island; plus N1a-b if `bounce`'s place
assignments box `v`), **F1 + F2** (f32), **N3** (nested paths), **N4** (`for mut p in v` write-back form), **N2**
(the read-only `for p in v`). The approved prefix covers the first and the f32 half of the second.

## 6. Cumulative table and next steps (*estimates*)

| after | nbodyf32 | ecsf32 | nbody f64 | strings | loop5m |
|---|---|---|---|---|---|
| today (measured) | 82.78x | 64.72x | 4.86x | 5.61x | 0.97x |
| N1a, N1 | 82.8x | 64.7x | 4.9x | 5.6x | 0.97x |
| + F1 | 3.6-7.2x | 64.7x | 4.9x | 5.6x | 0.97x |
| + F2 | 1.3-1.8x | 64.7x | 4.9x | 5.6x | 0.97x |
| + nbody ladder (S1-S3, hoisted rows) | below 1.0x (*estimate* 0.2-0.4x) | 64.7x | 1.0-1.7x (the ladder's own projection) | 5.6x | 0.97x |
| + N2, N3, N4 (with F2) | | 0.8-1.2x | | | |
| + strings place-borrow | | | | below 1.0x if the lever removes 6x of the steady time (needed: steady 6.27x, `compare-node.txt`) | |
| + loop5m constant range | | | | | below 1.0x (steady is 1.24x, needs 20% off) |

**Still losing after F2:** nbodyf32 (marginally), ecsf32 (badly), nbody f64, strings. loop5m is at 0.97x total and loses on
steady (1.24x), so a total win at 100x is a rounding matter.

**Next steps, in order.**
1. **nbody ladder S1-S3 and hoisted rows** (`interp-nbody-ladder.md`): moves nbody f64 and nbodyf32 together. The ladder
   doc's own gates (E1: ns per Ir for float-bound code; E3: access cost) decide the order of its sub-steps.
2. **N2, N3, N4** (`interp-struct-loops-nested.md` sections 4 and 2): moves ecsf32. N3 needs the unshare pass of section
   5.4 of that document (shared nested `Rc`s block views). N2 needs N1a.
3. **Strings place-borrow**: strings runs 20M iterations in 1.54 s (77 ns per iteration) against Node's 0.2456 s steady
   (12 ns per iteration), `compare-node.txt`. It needs about a 6x cut in steady cost. Not designed here; the lever is
   reading string places without cloning the `Value` (the place machinery profile of `interp-e1-e6-game-shapes.md`
   E3(a) reading 1).
4. **loop5m constant range**: the loop bound is a constant, so the range count and overflow guards can be hoisted
   out of the loop. About 20% of steady time is needed (1.24x -> 1.0x). Not designed here.

## 7. Why the f32 ratios grow with size (profiled 2026-12-04, before any code change)

The red rows read nbodyf32 5.7x -> 34x -> 82.8x and ecsf32 3.1x -> 25x -> 64.7x from 1x to 100x (total cpu,
`bench/interp/scaling-node.json`, 2026-11-25). The suspicion was a per-iteration cost that grows with size (boxing, a
conversion per turn). It is not. **Our cost per unit of work is flat; Node's falls.** Per unit, from the same file:

| kernel | unit | ours 1x / 10x / 100x (steady) | Node 1x / 10x / 100x (steady) |
|---|---|---|---|
| nbodyf32 | step | 44.7 / 44.1 / 44.2 us | 1.88 / 0.57 / 0.41 us |
| ecsf32 | entity-frame | 2.30 / 2.27 / 2.27 us | 151 / 23 / 12.6 ns |

V8 tiers the kernel up as it runs, and its ~30 ms start-up is amortized, so the ratio climbs toward the steady gap.
The 100x ratio is the real gap. There is no size effect to remove; the per-unit cost has to come down.

**Profiles** (`sample`, rc.5 = `next/v0.50.0` 1629e243a, on the loaded Mac: shares of samples, not timings):

- **ecsf32: 72% of the interpreter thread is `integrate`'s `for p in mut v`** (`resolved/forloop.rs::for_stmts`,
  counter `forwb` = one per call). It runs in the closure engine as the write-back loop: every element and frame
  resolves its places (`place::resolve_place_in`, `assign_to_place`), clones the `Entity` value and drops it
  (`Value::clone`, `drop_glue`, `StructVal` `clone_from_ref_in`), and allocates (`malloc`/`free` about 20% of
  samples). `bounce`, a `while` over nested row views (`nestview`), is about 7%. The index-loop form of that loop
  already exists (stage 1 of [interp-for-in-mut.md](interp-for-in-mut.md), soundness note
  [for-mut-lower.md](interp-soundness/for-mut-lower.md)), but on rc.5 it is **off by default** (`--for-mut-lower`). With it
  on, `forwbdirect` fires 50 times at 1x, the loop compiles to machine code over nested rows, and outputs are
  identical. Loaded-Mac steady times, three runs each, default -> switch on: 1x 54-84 -> 9-17 ms, 10x 1.0-1.4 s ->
  54-83 ms, 100x 4.0-5.2 s -> 0.27-0.44 s (indicative only; the PC measures).
- **nbodyf32: the 82.8x row predates F1 and F2** (f3bf7d152, a4897b154). On rc.5 `advance` compiles as a function unit
  (`fnunit` once per step, `f32units`, `rowview`, `hoisted`), and 100x runs in about 0.6 s on the loaded Mac against
  11.06 s in the matrix. What remains is per call, so per step, and flat with size: the machine code itself is about
  26% of samples, filling the row view of the 5-body vector on entry (`jit/rows.rs::fill`) about 16%, and argument
  places, value clones and drops, and allocation most of the rest. That is the per-call row hoisting of the nbody
  ladder (section 5.1), not a size effect.

**Fix taken (branch `perf-interp-formut-default`):** run stage 1 of the writing-loop lowering by default.
`WJ_FOR_MUT_LOWER=0` turns it off; `--for-mut-lower` stays and is now the default. The soundness argument is
unchanged (the accepted bodies cannot fail and touch only `p`'s fields). Regression bench:
`tests/interp_f32_kernel_cost_test.rs` runs the ecsf32 shape at two frame counts and fails if the steady time per
entity-frame grows with size, or if the writing loop costs clearly more than its hand-written index-loop twin at the
same size (the switch turned off fails it: mutation-checked).

## 8. Open questions

1. **ns per Ir on float-bound code** (nbody-ladder item E1): every wall-to-Ir conversion in this plan uses 0.084-0.092.
   If float-bound code runs at 0.15 ns per Ir, all budgets above shrink by 40%.
2. **Does boxing from `place.rs:68` (place assignment) block the for-in loops of the real kernels?** If yes, N1a-b is
   required for ecsf32 and the approved prefix is not enough for N2. A probe with `WJ_JIT_DEBUG=1` on a function that
   has `v[i].x = ..` and a `for p in v` decides it (not run: this plan was written read-only).
3. **How many builtins return a reference into the receiver?** The `returns_place` flag needs the list. The test that
   the flagged set equals the set returning `Value::Ref` makes the list self-checking, but the size of the set is not
   measured.
4. **Cost per field access through a helper** (the F1-only case): unmeasured; the 3.6-7.2x band for nbodyf32 after F1
   spans that uncertainty.
5. **The ecsf32 end state is on the budget line** (section 5.2). If N2-N4 land at the top of the 260-380 band, ecsf32
   stays marginally slower than Node and the loop fusion lever becomes necessary.
