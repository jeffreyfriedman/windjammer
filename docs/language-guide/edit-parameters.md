# `edit` parameters: changing the caller's variable

A Windjammer function reads its parameters. When a function is meant to change a variable of its caller, both sides
say so with one word, `edit`: the parameter is declared `edit n: T`, and every call marks the argument `edit a`.

```wj,run
fn bump(edit n: int) {
    n += 1
}

fn main() {
    let mut count = 1
    bump(edit count)
    println("${count}") // expect: 2
}
```

Reading the call is enough to know what it changes. `bump(edit count)` changes `count`; `show(count)` cannot.

## The rule

- **A parameter without `edit` is read-only.** The body may not assign it, assign one of its fields or elements, call a
  method that changes it (`push`, or a method of yours that changes `self`), or pass it on as `edit`. How it is passed
  (a borrow or a move) is still decided by the compiler.
- **An `edit` parameter changes the caller's variable**, for every type: numbers, strings, lists, structs. Assigning it a
  whole new value (`p = P { n: 0 }`) writes the caller's variable too. A parameter always names its own place: it
  is never pointed at another one (`p = &mut other` is `WJ0218`).
- **Every call marks exactly the `edit` arguments.** A missing marker, or a marker on a parameter that is not `edit`, is
  the error `WJ0218`, which names the rewrite.
- **`edit` marks a place:** a variable, a field or an element (`edit a`, `edit p.pos`, `edit grid[r]`,
  `edit self.items[i]`). A call result, a constant or an arithmetic expression is not a place; bind it first with
  `let mut v = ..` and pass `edit v`.
- **The place must be changeable:** a `let mut` variable, an `edit` parameter, or a field of `self` in a method that
  changes `self`. Passing a `let` variable is `WJ0051`, whose fix adds the `mut`.
- **A `let mut` variable may be passed to a read-only parameter** unmarked; the callee only reads it.

```wj,run
struct Ship { hull: int, name: string }

fn repair(edit s: Ship, amount: int) {
    s.hull += amount
}

fn describe(s: Ship) -> string {
    "${s.name}: ${s.hull}"
}

fn main() {
    let mut ship = Ship { hull: 40, name: "Wayfarer" }
    repair(edit ship, 25)
    println(describe(ship)) // expect: Wayfarer: 65
}
```

## Changing a private copy

To change a parameter's value without touching the caller's variable, copy it into a local first. The copy is a plain
`let mut`, so it reads the same as any other local:

```wj,run
fn countdown(n: int) -> string {
    let mut n = n
    let mut out = ""
    while n > 0 {
        out = out + "${n} "
        n -= 1
    }
    out
}

fn main() {
    let start = 3
    println(countdown(start)) // expect: 3 2 1
}
```

An `edit` parameter is the caller's variable, so the body may not change it and also give its value away (return it,
store it, or hand it to a function that keeps it). That is `WJ0211`. `wj check` shows the rewrite to the copy above. It is
suggested, not applied by `wj fix`, because the caller's variable would stop changing. To do both, keep `edit` and give
away a copy:

```wj,run
fn exclaim(edit s: string) -> string {
    s.push_str("!")
    s.clone()
}

fn main() {
    let mut a = "hi"
    println(exclaim(edit a)) // expect: hi!
    println(a) // expect: hi!
}
```

## Passing an `edit` parameter on

An `edit` parameter is itself a place, so a function can hand it to another function that changes it:

```wj,run
fn bump(edit n: int) {
    n += 1
}

fn bump_twice(edit n: int) {
    bump(edit n)
    bump(edit n)
}

fn main() {
    let mut a = 0
    bump_twice(edit a)
    println("${a}") // expect: 2
}
```

Two fields of one value are two places, so `swap_hp(edit w.left, edit w.right)` is fine.

## Methods and `self`

The receiver is never marked: `ship.repair(10)` changes `ship` when `repair` changes `self`, as before. Whether a method
changes `self` is still inferred from its body. When a method is called by its path, the receiver becomes the first
argument and is marked like any other: `Ship::repair(edit ship, 10)`.

## Functions and closures as values

An `edit` parameter is part of a function's type. `fn fill(edit v: Vec<int>)` has the type `fn(edit Vec<int>)`, and a
closure that changes its parameter says so the same way, `|edit w: Vec<int>| ..`. A call through the value marks the
argument exactly as a direct call does:

```wj,run
fn fill(edit v: Vec<int>) {
    v.push(7)
}

fn apply(f: fn(edit Vec<int>), edit v: Vec<int>) {
    f(edit v)
}

fn main() {
    let mut a: Vec<int> = []
    apply(fill, edit a)
    let g = |edit w: Vec<int>| w.push(9)
    g(edit a)
    println("${a.len()} ${a[0]} ${a[1]}") // expect: 2 7 9
}
```

`g(a)` without the marker, or `g(edit a)` for a closure whose parameter is not `edit`, is `WJ0218`, as for a direct call.
Handing such a function to a place whose type does not say `edit` (a `fn(Vec<int>)` formal, a field, a core method such
as `for_each`) is `WJ0212`: the call through the value would change a copy, and the change would be lost.

## One place, one name

Inside a call, each `edit` parameter is the only name for its place. Two `edit` arguments of one call may not reach the
same place, and neither may the receiver of a method and one of its `edit` arguments. Both are `WJ0219`:

```wj
struct Tank { level: int }

impl Tank {
    fn take_from(self, edit other: Tank) {
        self.level += other.level
        other.level = 0
    }
}

fn main() {
    let mut a = Tank { level: 3 }
    let mut b = Tank { level: 4 }
    a.take_from(edit b) // fine: two places
    a.take_from(edit a) // WJ0219: the receiver and `edit a` are one place
    println("${a.level} ${b.level}")
}
```

Two fields of one value (`edit w.left, edit w.right`) and two literal elements (`edit v[0], edit v[1]`) are distinct
places; `edit v[i], edit v[j]` is refused, since `i` and `j` may be equal.

A plain argument may read the place an `edit` argument lends. Arguments are evaluated before the call, so the callee
gets the value the place had then, and its writes do not change it:

```wj,run
fn add_twice(edit a: int, b: int) {
    a += b
    a += b
}

fn main() {
    let mut x = 1
    add_twice(edit x, x)
    println("${x}") // expect: 3
}
```

## No `&mut` in source

A place is changed by naming it, so `&mut` is never written. `let r = &mut x` followed by `*r += 1` is `WJ0220`; write
`x += 1`. `wj fix` makes that rewrite when the reference is never pointed elsewhere or declared again in its block, and
leaves the rest (a pattern or a closure parameter that reuses the name, a field written by shorthand) to you. A struct
field holds a value, never a reference to a local.

## The word `edit`

`edit` is a contextual word. It is the marker only when it is followed, on the same line, by a name: in a parameter
list (`edit n: int`) or an argument (`edit a`, `f(x: edit a)`). Everywhere else it is an ordinary name, so a variable,
field, function or parameter called `edit` keeps working (`edit(a)` calls a function named `edit`; `edit: int` declares
a parameter named `edit`).

## Forms that are not Windjammer

| Written | Write instead |
|---|---|
| `fn f(x: &mut T)` | `fn f(edit x: T)` |
| `f(&mut a)` | `f(edit a)` |
| `fn f(mut x: T)` | `fn f(edit x: T)` to change the caller's variable, or `fn f(x: T)` with `let mut x = x` |
| `p = &mut other` (a parameter) | `p = other` assigns the value |
| `let r = &mut x` | name `x` itself (`WJ0220`) |
| `fn f(edit self)` | `fn f(self)`: the receiver is never marked |
| `fn f(edit x: int = 0)` | an `edit` parameter has no default |

`wj check` reports the first four as `WJ0218` and the fifth as `WJ0220`, with the rewrite; the last two do not parse. Moving an existing project is described in
[the migration note](edit-migration.md).
