---
status: proposal
last_verified: 6d8565486439
---
# Interpreter fast paths: guards decided by name, and what replaces them

> **Proposal; guards 3, 5 and 6 are fixed, guard 1's invariant is recorded (no code change), the others are not implemented.** A review of the nested-rows, `for`-in-struct and `f32` work (stages N3/N4, see
> [interp-struct-loops-nested.md](interp-struct-loops-nested.md)) found six fast-path guards that key on a name where
> a declaration or a resolved binding could decide. This note checks each one against the walker (the reference
> semantics, `--engine=walker`): can a name collision make the fast path print something else? File and line
> references are to the merge of `next/v0.50.0` (93a85daba) with `perf-interp-n3n4-fixups` (b3dabf1a1).

## Summary

| # | Guard | Collision reaches a different output? | Fix | Size |
|---|---|---|---|---|
| 1 | struct identity by `same_name` (first element, row views) | no: the name is not load-bearing | none needed; **invariant recorded, no code change** ([note](interp-soundness/declared-type-guards.md)); pointer-only compare is a non-goal unless Ir shows it matters | done |
| 2 | `Shape::nested_field` by field name | no: the walker also finds fields by name | none needed | none |
| 3 | `boxed_ident` as "may hold a reference" | **yes**, for programs `wj check` rejects (W0004) but `wj run` runs | deopt a call whose unboxed parameter receives a reference | **fixed** ([note](interp-soundness/declared-type-guards.md)) |
| 4 | `loop_var_mutated` (syntactic) | no: walker and closure engine share the predicate | none left: ADR-0049 picks the writing loop by syntax (`for p in mut v`) and removed the scan | **retired** |
| 5 | `read_boxed_raw` falls back to a lookup by name | **yes**, in programs `wj check` accepts | do not declare value-pattern names as locals | **fixed** ([note](interp-soundness/declared-type-guards.md)) |
| 6 | `as_iter` matches `type_name() == "Receiver"` | no engine divergence; the same code also overflows the stack on a non-iterable native | downcast instead of the name; error for a non-iterable native | **fixed** ([note](interp-soundness/declared-type-guards.md)) |

Recommended order: 6 (a crash in checked programs), 5, 3, then 1, then 4.

## 1. Struct identity by name

**Where.** `same_name` (`src/interpreter/resolved/jit/kinds.rs:63`) compares two `Rc<str>` by pointer, then by
bytes. It decides struct identity in `flat_is` / `shape_is` (`kinds.rs:79`, `kinds.rs:103`), in the row-view builds
`rows::fill`, `rows::fill_nested` and `rows::nested` (`src/interpreter/resolved/jit/rows.rs:149`, `rows.rs:156`,
`rows.rs:218`, `rows.rs:250`) and in OSR (`src/interpreter/resolved/jit/osr.rs:363`). A unit's entry guard,
`class_of_is` (`kinds.rs:121`), looks only at element 0 of a vector.

**Collisions considered.**

- Same-named structs in two modules: unreachable. `type_keys.rs` keys a duplicated name by module path (`b::P`), and
  `register.rs:136` stores every struct under its key and gives its values the key as `rc_name`. Two declarations
  never share a key.
- Generics (`W<f32>` and `W<f64>`): one name, different cell types; `ty_is` compares every scalar field's exact type
  (width and `f32`/`f64`), so the view is refused.
- Aliases (`type Q = P`): one declaration, one key.
- Values built outside a declaration: builtins name structs by literal (`builtins/std_fns.rs`, `std_proc.rs`,
  `map.rs` `__Entry`, ...), the effect-port codec by the decoded name. A user struct with the same text as one of
  them is the one way two declarations can share a name.
- Elements after the first: `class_of_is` checks element 0 only, but no access relies on that. A view is built by
  `fill`/`fill_nested`, which check every element; without a view, `rt::field` and `rt::nested_field`
  (`src/interpreter/resolved/jit/rt.rs:260`, `rt.rs:377`) find the field by name per access and `bits` checks the
  cell's type, failing the unit (closures run the statement) on anything else.

**Why no collision changes output.** The invariant is that every native read or write checks the field's name at its
position, the cell's exact type, `uid == 0` and unique ownership, per value, at view build or per access. The
walker's field semantics depend only on field name to cell and on the cell's own tag: `retag`
(`src/interpreter/eval_stmt.rs:544`) reads the old cell, never the declaration. Two structs that pass the per-field
checks therefore read and store exactly as the walker does, whatever their names. The struct-name test is a cheap
early refusal, not a soundness condition.

**Status: invariant recorded, no code change.** The invariant and the sites that must preserve it are in
[declared-type-guards.md](interp-soundness/declared-type-guards.md). A non-goal unless Ir shows it matters: comparing names by pointer only (`Rc::ptr_eq`) is declaration identity, since every
value of a declaration shares its def's `rc_name`. Values named by a builtin or the
codec would then miss the view and take the helper path, which costs speed, never correctness. It saves the byte
compare that runs when the pointers differ, and only then. Gate any such change on the `rowview` and `nestview`
counters in `tests/interpreter_fast_paths_test.rs`.

**No mutant.** A `rowname` mutant (drop the struct-name test in `fill`) would survive the parity suites as an
equivalence, which is why none is added. The load-bearing per-field checks already have killers (`f32cellfill`,
`nestcellfill`, `nestpath`).

## 2. `Shape::nested_field` by field name

**Where.** `kinds.rs:151`, called while lowering `v[i].a.f` (`src/interpreter/resolved/jit/lower_expr.rs:700`,
`lower_expr.rs:770`, `lower_expr.rs:852`).

**Collisions.** None reachable. The names come from the expression's own field names, and the walker resolves
`v[i].a.f` by the same names. Field names are unique within a declaration, and both sides take the first match.
`a` is lowered as nested only when element 0 held a struct there. `rows::nested` checks every element's `a` (name,
field names, cell types). Without a view, `rt::nested_field` checks both names at their positions. An `a` that holds
another struct in a later element, such as a boxed trait object, fails the unit, and the closures run the statement
and get the walker's result or error.

**Proposal.** None. The name is the walker's own key here.

## 3. `boxed_ident` as "may hold a reference"

**Where.** `src/interpreter/resolved/compile.rs:140`. It decides the by-reference `for` form in
`src/interpreter/resolved/forloop.rs:94`, and returns, tails and assignments go to the walker in `compile.rs:396`,
`compile.rs:468`, `compile.rs:720`, `compile.rs:747` and `compile.rs:759`.

**The invariant it assumes.** An unboxed slot never holds a `Value::Ref`. Locals keep it: `raw_let` declares a boxed
slot, and a raw assignment boxes its target (`compile.rs:753`). Parameters keep it only for checked programs. The
walker passes a reference to a parameter its callee changes (`param_mutation`, `src/interpreter/call.rs:340`), and
`compile.rs:206` boxes exactly those parameters. An explicit `&mut w` argument, however, is passed as a reference to
any parameter (`call.rs:841` keeps it). `wj check` rejects such an argument (W0004), but it is a lint, so `wj run`
runs the program.

**Repro** (walker `13 10`, resolved `6 10`; the closure changes `w[2]` while `g` iterates it):

```wj
fn g(v: Vec<int>, f: fn(int)) -> int {
    let mut s = 0
    for x in v {
        f(x)
        s += x
    }
    s
}

fn main() {
    let mut w = [1, 2, 3]
    let r = g(&mut w, |x| { w[2] = 10 })
    println("${r} ${w[2]}")
}
```

The walker iterates `v` by reference (`for_source` on the `Ref`) and sees `w[2] == 10` on the third turn. The closure
engine reads the unboxed slot by value and iterates the snapshot.

**Proposal.** Make the invariant hold at the one place it breaks. In `bind_params`
(`src/interpreter/resolved/mod.rs:288`), an unboxed parameter that receives a `Value::Ref` returns `Ok(false)`, and
the existing deopt hands the call to the walker (`deopt_args`, `mod.rs:244`). The arguments of the `bound` entry need
the same check, because compiled callers fill the slots directly. Closure parameters (`closure.rs`) need it too. Cost:
one tag compare per unboxed, non-integer parameter per call; an integer parameter already matches `Value::Int` first.
Checked programs never deopt. Add a `fallback` counter and assert that it is zero on the parity programs. No compiler
API is needed.

**Mutant.** `paramref`: skip the check. Killed by the program above added to the engine-parity suite (parity compares
the walker's stdout).

## 4. `loop_var_mutated` is syntactic

**Status: retired by [ADR-0049](../adr/0049-for-loop-writes-and-copies.md).** A loop writes its elements only when
it is spelled `for p in mut v`; a by-value loop that changes its variable is WJ0208. `loop_var_mutated`, its cache
and the cache fix for call-graph cycles are gone; the cycle programs `tests/engine_parity/loop_mut_scc_order*.wj`
stay as parity programs in the new spelling. The rest of this section is the analysis as it stood before.

**Where.** `src/interpreter/analysis.rs:124`, used by the walker (`eval_stmt.rs:310`) and by the closure engine
(`forloop.rs:87`). It is cached per loop body in `loop_mut_cache`.

**Collisions.** The scan collects names, not bindings. A body that shadows the variable (`let mut p = p` followed by
`p.x = 1`) counts as changing it. A method call counts as mutating when *any* type has a method of that name that
mutates `self` (the filter on `it.methods` by method name, `analysis.rs:312`). Both over-approximate toward the
write-back form.

**Engine divergence: none.** Both engines call the same function on the same syntax tree. The cache is shared, and its
inputs (`it.methods`, `param_mutation`, compiled facts) are fixed once the program is loaded. A spurious write-back
stores each element's turn-start copy back, which costs a store (and a copy-on-write unshare when the vector is
shared) but prints the same unless a callee changes the current element during the same turn. I did not construct
such a program. The question that remains is interpreter against compiled build, not fast path against walker.

**Proposal.** Decide by the compiler's decision, as `compiled_mut_ref` already does for parameters
(`analysis.rs:109`). Codegen chooses per loop between iterating `&mut` and a copy. Export that as a fact keyed by the
loop's location, and have `loop_var_mutated` return it when present, with the syntactic scan as the fallback for
programs without facts. The parser already records `for mut` bindings (`loop_mut_bindings`,
`src/parser/statement_parser.rs:318`), and ADR-0002 makes `mut` a requirement (WJ0051), so the declaration is
available. Using it alone, without the codegen fact, would change the semantics of `for mut p in v` loops that never
change `p`. Cost on the hot path: none. The lookup replaces the cache lookup per loop entry. Needs a compiler API
addition (a per-loop "iterates by `&mut`" fact), so this one is opus.

**Mutant.** `forwbscan`: ignore the fact and use the scan. It is killed by a compiled-build comparison program under
`tests/f32_parity/` whose loop shadows its variable and calls a same-named mutating method of another type.

## 5. `read_boxed_raw` falls back to a lookup by name

**Where.** `src/interpreter/resolved/island.rs:141` (also `read_boxed`, `island.rs:127`, and `read_boxed_arg`). If
the boxed slot does not hold a `Ref`, the name is resolved with `eval_path_value`, which looks at module scope only
(functions, constants, variants). It is used by `forloop.rs:100` and `src/interpreter/resolved/matching.rs:35`.

**How the slot ends up unbound.** A `let` with a compound pattern runs as a walker island, which declares a boxed slot
for every name from `pattern_names` (`compile.rs:703`, `compile.rs:707`). The walker's `match_pattern` treats a name
that is any enum's variant name as a value pattern and binds nothing (`src/interpreter/pattern.rs:92`). The slot stays
unbound and shadows an outer local of that name. The walker reads the outer local; the closure engine falls back to
module scope.

**Repro** (passes `wj check`; walker prints `7`, resolved fails with "cannot find value `Red` in this scope"):

```wj
enum Color { Red, Blue }

fn total(Red: Vec<int>) -> int {
    let (Red, k) = (Color::Red, 1)
    let mut s = 0
    for x in Red {
        s += x
    }
    s + k
}

fn main() {
    println("${total([1, 2, 3])}")
}
```

`Red.len() + k` in place of the loop diverges the same way, through `read_boxed`.

**Proposal.** At compile time, do not declare a name the walker will not bind. In `compile.rs:703`, filter compound
`let` patterns with `matching::value_pattern` (`matching.rs:223`), as `match` arms already do (`matching.rs:63`). A
top-level identifier pattern is excluded from the filter, because the walker's `let` binds it directly
(`eval_stmt.rs:87`). The name then resolves at compile time to the slot the walker would find. Cost: none at run
time. The fallback in `read_boxed*` is then reached only by names the walker really leaves unbound. Count it, and
assert zero on the parity programs. No compiler API is needed.

**Status: fixed.** Mutant `letvalpat`: keep declaring value-pattern names. Killed by
`tests/engine_parity/let_value_pattern_shadow.wj` (the program above) in the `f32_bits` mutant gate.

## 6. `as_iter` matches `type_name() == "Receiver"`

**Where.** `src/interpreter/iter.rs:88`. It is shared by both engines.

**Collisions.** A user `struct Receiver` is a `Value::Struct` and never reaches that arm. A crate-host handle is a
`Value::Native` whose `type_name` is the Rust type's last segment (`src/interpreter/crate_host/handle.rs:47`). A
binding to any crate type named `Receiver` matches the arm, the downcast in `receiver_iter` fails, and the loop fails
with "not a receiver". Both engines behave the same way.

**A crash on the same path.** A native that is not a receiver and has no `iter_items` (the default) goes to
`it.to_items(other)`, and `to_items` sends a native back to `as_iter` (`eval_stmt.rs:448`). The two recurse until the
stack overflows. This program passes `wj check` and aborts in both engines:

```wj
use std::time::Instant

fn main() {
    let t = Instant::now()
    let mut n = 0
    for x in t {
        n += 1
    }
    println("${n}")
}
```

**Proposal.** Dispatch on the type, not the name. Use `if let Some(Value::Iter(i)) = receiver_iter(&v, false)`, which
is a `TypeId` compare through `as_any`, then `iter_items`. A native that is neither gets the walker's "`X` is not
iterable" error and never goes back to `to_items`. Cost: one vtable call and a 16-byte compare per loop entry, in
place of an 8-byte string compare. Nothing changes per iteration. Under the class rule (rule 13 in `AGENTS.md`), add a
gate that iterates one value of every registered native type and requires a value or an error, never an abort.

**Status: fixed.** Mutant `iternative`: a non-iterable native goes back to `to_items` (the crash); killed by the
native-iteration gate in `tests/interpreter_fast_paths_test.rs`. The by-name half has no mutant (a native named
`Receiver` that is not a receiver exists only behind a crate host).

## Order and sizing

1. **6**: a crash in checked programs, about 20 lines plus the native-type gate. Sonnet.
2. **5**: a wrong answer in checked programs, one filter line, a counter and a parity program. Sonnet.
3. **3**: a wrong answer in programs `wj check` rejects, a deopt check in two bind paths and closures, and a parity
   program. Sonnet.
4. **1**: done as a documentation change; the pointer-only compare stays a non-goal unless Ir shows it matters.
5. **4**: a new compiler fact and an interpreter consumer, plus a compiled-build parity program. Opus for the fact's
   design (where codegen decides, and keying by location across modules); sonnet can implement it afterwards.

Guard 2 needs nothing.
