# Moving a project to `edit` parameters (0.50.0)

From 0.50.0 a function changes its caller's variable only through a parameter declared `edit`, and every call marks
the argument `edit` (see [`edit` parameters](edit-parameters.md)). Before 0.50.0 the compiler inferred which
parameters a body changed. A program written that way now gets `WJ0218` from `wj check`, `wj build` and `wj run`
alike, each one with the rewrite.

## What changes in your source

For every parameter that a body changes, decide which of two meanings you want:

1. **The caller should see the change.** Declare the parameter `edit` and mark every call:

   <!-- ignore: a declaration and a call from two places in a larger program -->
   ```wj,ignore
   fn bump(edit n: int) { n += 1 }   // was: fn bump(n: int)
   bump(edit count)                  // was: bump(count)
   ```

2. **The change is private to the function.** Keep the parameter unmarked and copy it first:

   <!-- ignore: one function of a larger program, shown without a caller -->
   ```wj,ignore
   fn padded(s: string) -> string {
       let mut s = s
       s.push_str("  ")
       s
   }
   ```

A function that changes a parameter and also returns or stores it almost always meant the copy. A function that returns
nothing and changes a parameter almost always meant `edit`. When unsure, choose `edit`: it keeps the
behavior the program had.

The old reference spellings become the marker: `x: &mut T` is `edit x: T`, and `f(&mut a)` is `f(edit a)`. A `mut x: T`
parameter is either `edit x: T` or `x: T` with `let mut x = x`.

## Steps

1. Bump the project's compiler pin to 0.50.0 (`wj doctor` shows the running build).
2. Run `wj fix`. It applies every machine-applicable rewrite and repeats until none is left: a changed parameter is
   declared `edit` (the caller keeps seeing the change, as before), every call that passes a variable, a field or an
   element gains `edit`, `&mut a` becomes `edit a`, `x: &mut T` becomes `edit x: T`, and a `mut x: T` parameter becomes
   `x: T` with `let mut x = x` as the body's first line. `wj fix --check` lists the files it would change without
   touching them.
3. Run `wj check`. What remains needs a person: a call that passes a temporary to an `edit` parameter (bind it with
   `let mut v = ..` first), and any parameter whose change you would rather keep private (switch it to the copy).
4. Run the project's tests interpreted and compiled.

Every fix is also published by `wj check --json` (`"replacement": "edit "`), so editors and agents can apply them one
diagnostic at a time.
