//! Row bounds checks of a versioned loop's fast copy, removed where they cannot fire (counters `boundselide`,
//! `boundsslow`).
//!
//! In a fast copy (`hoist.rs`) a row access `v[j].f` compares `j >=u L`, `L` the length of the row view the copy's
//! preheader validated (`HRow::len`), and leaves machine code when it holds (`row_access_fast`); an index an inner
//! loop never defines is checked once at that loop's preheader, and each access leaves on the result (`hoist_idx`,
//! `HIdx::bad`). Where `j <u L` is proved, the compare and the exit are left out and the access reads or writes the
//! element `j` names directly. A wrong proof is an out-of-bounds memory access, not a wrong number: every rule below
//! refuses when unsure.
//!
//! Proof. Let `V` be the versioned loop whose fast copy holds the access and `P` its preheader. The fast copy is
//! entered only from `P` (its first block is sealed after its one branch, and a fast copy versions no loop: its loops
//! take `loop_rows`' `Mode::Fast` arm), and it calls no helper that clears a row view or changes a `Vec`'s storage
//! (`SAFE_CALLS`; any other call abandons it, `note_call`), so it runs no closure-run statement either: every
//! definition of a variable in it is machine code lowered from its syntax, and `L` is the same for the whole copy.
//! An access `v[j].f`, `j` a local of the machine code (`Bind::Var`) written as the index itself (`Row::index`; never
//! a nested row), is elided when an active record of a `while` loop `W` (below; `W` may be `V`) has the conjunct
//! `j < n`, its `n` is in the facts `P` checked for this row (`Bnd::p`), and `j` is unsigned or known non-negative:
//! 1. `j < n` held at `W`'s head in the current iteration of `W`, and neither `j` nor `n` changed since. A record is
//!    made at the head of a `W` in the fast copy whose condition is `j < n` or an `&&` chain with that conjunct (`<`
//!    only; never an `||` operand), so the body runs only after it evaluated true, and the conjuncts after it contain
//!    no call (F2). It is active from the head up to `W`'s first top-level statement `j += c` or `j = j + c`, which
//!    deactivates it (`bnd_stmt`): an access lowered while it is active runs after the head and before that
//!    statement in the same iteration (a `continue` goes back to the head, which compares again; a `break` leaves
//!    `W`; that statement is top-level, so it is not passed and then returned to without the head). Nothing in `W`
//!    defines `j` but that statement, by the conditions of `ovf_elide.rs`'s proof (`Scan`, `unshared`): no other
//!    assignment to the name `j` at any depth, no pattern binding the name `j`, `j` never handed out (an argument by
//!    itself or as `&j` / `&mut j`, a method receiver), no closure, block or task expression, and `j` not a walker
//!    slot. `j` and `n` are the variables the names resolve to at the head; the access's index resolves to the same
//!    variable `j` (by variable, not by name: a shadowing `let j` is another variable).
//! 2. `n <=u L`. `n` is a variable bound by an immutable `let n = x.len()` lowered as the runtime length of a `Vec`
//!    in slot `s` (`bnd_let`; the rule of `ovf_elide.rs::ovf_len_let`), a `usize`, visible at `P`; the accessed row is
//!    a row of slot `s` (F3), and `P` compared `n <=u L` with that row's `L` before entering the fast copy (the slow
//!    copy runs when it fails: `boundsslow`). The `let` is `n`'s only definition (the front end refuses an assignment
//!    to a local not declared `mut`, WJ0051), and it ran before `P` (it is visible there): within the copy `n` is the
//!    value `P` compared. `n` is identified by its variable: a `let n` inside `V` binds another one, which `P` did not
//!    compare. `L` is the row of the access (its slot and shape, the `HRow` it reads): a fact for another row proves
//!    nothing about it.
//! 3. The compare `j < n` was unsigned or `j >= 0`. `int_cmp` compares unsigned when `j` is a `u64` or `usize` (`n`
//!    is a `usize`); otherwise a negative `j` compares below `n`, so `j` must be known non-negative (`Bnd::nn`, F5).
//!    Every definition in `V` (its condition and body, at any depth) of a variable named `j` is a `let` or `j += c` /
//!    `j = j + c` with `c` a positive literal, and `j` is never handed out there (`nn_ok`): the increments keep a
//!    non-negative value non-negative (an overflowing one leaves machine code first). A `j` visible at `P` is compared
//!    `>= 0` there (a failure runs the slow copy); a `let` in `V` binding `j` is known non-negative when its value is
//!    a non-negative literal, a variable known non-negative, or a sum of such (`bnd_let`; an overflowing sum leaves,
//!    and a typed `let` keeps the value or leaves).
//!
//! F6 (eligibility, not proof). A signed `j` visible at `P` gets its compare only when a `let` lowered in the same
//! unit declared it with a non-negative start (a non-negative literal, a variable so declared or known non-negative,
//! or a sum of such) and every statement lowered between that `let` and `P` defines it only by a `let` or `j += c` /
//! `j = j + c` and never hands it out (`Bnd::decl`, `bnd_decl_stmt`). Any other `j` (declared negative, as in
//! `let mut j = -1`; reset since; a parameter; a live-in of a loop unit) is not eligible: its fast copy keeps the check
//! and `P` compares nothing for it, so it never takes the slow edge. The compare at `P` stays the proof: the lowering
//! order is the source order, which misses a definition reached through an enclosing loop's back edge (program
//! `refused_nnp`).
//!
//! So `j <u n <=u L` when `j` is unsigned, and `0 <= j < n <= L` otherwise: `j <u L`, the element exists and the
//! check would not fire. An index hoisted to a loop `X`'s preheader inside the fast copy (`hoist_idx`: an index `X`
//! never defines) is elided the same way, at that preheader: the records active there prove `j <u L` once, and every
//! access in `X` reads the element of that same value (E2).
//!
//! Debug builds keep every elided compare as an oracle: when it holds they leave machine code with the error
//! `internal: bounds` (`rt::bounds_trap`, raised like a closure-run statement's error) before the load or store, so a
//! wrong proof shows in the differential tests as that error instead of the walker's. Release builds emit no compare.
//!
//! The slow edge (`boundsslow`) costs the whole fast copy for that entry: the slow copy is the first pass's code (every
//! check kept, nothing hoisted), measured at about 10% more instructions than the unversioned loop on a program whose
//! compare always fails. After F6 what is left there is a `j` made negative through a back edge, and `n > L` after the
//! `Vec` shrank between `let n = v.len()` and `P` outside the lowered code (accepted: both are rare, and the run is
//! the same as without this module, only slower).
//!
//! Not covered (the check is kept): an index that is not a local itself, a nested row, `<=`, a bound that is not an
//! immutable length of the accessed `Vec`, a `for` loop's counter, an access after the increment. Nothing is claimed
//! for `grid[i][j]`: a nested row access is not lowered, so its loop stays with the walker (program `grid`).
//!
//! Test-only mutants (debug builds), one per dropped condition: `bndle` (`<=`), `bndor` (an `||` operand),
//! `bndcond` (a call after the conjunct), `bndtop` (the record stays active after the increment), `bnddefs` (other
//! definitions of `j` in `W`), `bndalias` (`j` handed out, in `W` and in `V`), `bndboxed` (a walker slot), `bndlen`
//! (any immutable integer `let` is a length, of every row), `bndmut` (a `let mut` length), `bndslot` (a length
//! compared with every row of `V`), `bndguard` (`P` does not compare `n <= L`), `bndname` (`n` matched by name),
//! `bndwhite` (any definition of `j` in `V`), `bndnnp` (`P` does not compare `j >= 0`), `bndnninit` (any `let` value
//! is non-negative), `bndhoist` (every hoisted index elided), `bnddecl` (F6 off: every signed live-in `j` gets its
//! compare at `P`; it changes no output, only the counters, so its test checks them). `bndlen` and `bndslot` leave
//! the runtime compare at `P`, which sends their programs to the slow copy: each is killed paired with `bndguard`,
//! which has no program of its own (no lowered statement shrinks a `Vec`, so `n <= L` fails at `P` only for a bound
//! that is no length of the row).
//! `bndalias` and `bndboxed` guard each other (the walker boxes a local it hands to a writing callee) and are killed
//! as a pair. `bndcond` cannot be killed: a fast copy calls no function that could write `j` (`SAFE_CALLS`), so the
//! mutant elides a check that cannot fire; its test checks the counter.
//! `nofast-boundselide` keeps every check.

use super::kinds::{mutant, unsigned_repr, Class, Ty};
use super::lower::{Bind, Lo, Mode, E, NO_SLOT, S};
use super::ovf_elide::{conjuncts, find_inc, inc_step, Scan};
use super::rows::RowView;
use super::rt;
use crate::interpreter::int::IntTy;
use crate::parser::{BinaryOp, Expression, Literal, Pattern, Statement};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{types, InstBuilder, MemFlags, Value as V};

/// A `while` loop's conjunct `j < n` that held at its head (proof, 1).
struct Rec {
    j: usize,
    n: usize,
    n_name: &'static str,
    /// The top-level increment of `j` that ends the record's reach (0: none).
    inc: usize,
    active: bool,
    /// `j` is a `u64` / `usize`: the compare was unsigned (proof, 3).
    unsigned: bool,
}

/// A fact the preheader `P` compared for the fast copy (proof, 2): `n <=u L` for a row.
struct Len {
    n: usize,
    name: &'static str,
    slot: usize,
    idx: usize,
}

/// What `P` compares before entering the fast copy (all must hold, else the slow copy runs: `boundsslow`).
pub(super) enum Fact {
    /// Variable `n <=u` the length of the row view at this context offset.
    Le(usize, i32),
    /// Variable `j >= 0`.
    NonNeg(usize),
}

/// What a `let` is to this module, decided before its name is bound (`bnd_let`, `bnd_bind`).
pub(super) struct LetFacts {
    len: Option<usize>,
    nn: bool,
    /// The name it binds when its value starts non-negative (`decl_nn`; F6).
    decl: Option<&'static str>,
}

#[derive(Default)]
pub(super) struct Bnd {
    /// Variables bound by an immutable `let` to a `Vec`'s runtime length, with that `Vec`'s slot.
    len: Vec<(usize, usize)>,
    /// The records of the `while` loops being lowered in the fast copy.
    recs: Vec<Rec>,
    /// The fast copy's length facts.
    p: Vec<Len>,
    /// The fast copy's variables known non-negative, and the `let`s that may add one.
    nn: Vec<usize>,
    lets: Vec<usize>,
    /// The unit's variables a `let` lowered in it bound to a non-negative start, defined since then only by
    /// whitelisted statements (F6; not cleared between fast copies: the lowering order is the source order).
    decl: Vec<(usize, &'static str)>,
    /// A check was elided (`Plan::boundselide`).
    pub(super) elided: bool,
}

impl Lo<'_, '_> {
    /// Before `let` statement `s` binds its name: whether it binds a `Vec`'s length (`len_call`: the receiver
    /// `lower_expr.rs::method` lowered a runtime `len` for) and whether its value is known non-negative (proof, 3).
    /// Test-only mutants: `bndmut` (a `let mut`), `bndlen` (any value, of every slot), `bndnninit` (any value).
    pub(super) fn bnd_let(&self, s: S, len_call: Option<E>) -> LetFacts {
        let Statement::Let { pattern, mutable, value, .. } = s else { return LetFacts { len: None, nn: false, decl: None } };
        let m = |n: &str| mutant(self.it, n);
        let fixed = (!*mutable && matches!(pattern, Pattern::Identifier(_))) || m("bndmut");
        let vec = match value {
            Expression::MethodCall { object, method, arguments, type_args: None, .. }
                if method == "len" && arguments.is_empty() && len_call.is_some_and(|o| std::ptr::eq(o, *object)) =>
            {
                match object {
                    Expression::Identifier { name, .. } => match self.lookup(name) {
                        Some(Bind::Handle(slot, Class::Vec(_))) => Some(*slot),
                        _ => None,
                    },
                    _ => None,
                }
            }
            _ => None,
        };
        let len = if !fixed {
            None
        } else if vec.is_none() && m("bndlen") {
            Some(NO_SLOT)
        } else {
            vec
        };
        let key = s as *const _ as usize;
        let nn = self.mode == Mode::Fast && self.bnd.lets.contains(&key) && (m("bndnninit") || self.nonneg(value));
        let decl = match pattern {
            Pattern::Identifier(n) | Pattern::MutBinding(n) if self.decl_nn(value) => Some(n.as_str()),
            _ => None,
        };
        LetFacts { len, nn, decl }
    }

    /// After a `let` bound variable `id`: keep what `bnd_let` found (a length is a `usize`; `bndlen`: any integer).
    pub(super) fn bnd_bind(&mut self, id: usize, f: LetFacts) {
        if let Some(slot) = f.len {
            let ok = match self.vars[id].ty {
                Ty::Int(t) => t == IntTy::Usize || slot == NO_SLOT,
                _ => false,
            };
            if ok {
                self.bnd.len.push((id, slot));
            }
        }
        if f.nn {
            self.bnd.nn.push(id);
        }
        if let (Some(name), Ty::Int(_)) = (f.decl, self.vars[id].ty) {
            self.bnd.decl.push((id, name));
        }
    }

    /// `e` starts a variable non-negative for F6: a non-negative literal, a variable of `Bnd::decl` or `Bnd::nn`, or a
    /// sum of such.
    fn decl_nn(&self, e: E) -> bool {
        match e {
            Expression::Literal { value: Literal::Int(k), .. } => *k >= 0,
            Expression::Identifier { name, .. } => {
                matches!(self.lookup(name), Some(Bind::Var(id)) if self.bnd.nn.contains(id) || self.bnd.decl.iter().any(|d| d.0 == *id))
            }
            Expression::Binary { left, op: BinaryOp::Add, right, .. } => self.decl_nn(left) && self.decl_nn(right),
            _ => false,
        }
    }

    /// Statement `s` is about to be lowered: a variable of `Bnd::decl` it may define otherwise than by a whitelisted
    /// increment, or hand out, leaves it (F6; only `s`'s own expressions: the statements of its blocks come here
    /// themselves).
    pub(super) fn bnd_decl_stmt(&mut self, s: S) {
        if !self.bnd.decl.is_empty() {
            self.bnd.decl.retain(|&(_, name)| defs_ok(s, name));
        }
    }

    /// `e` is a non-negative literal, a variable known non-negative, or a sum of such.
    fn nonneg(&self, e: E) -> bool {
        match e {
            Expression::Literal { value: Literal::Int(k), .. } => *k >= 0,
            Expression::Identifier { name, .. } => matches!(self.lookup(name), Some(Bind::Var(id)) if self.bnd.nn.contains(id)),
            Expression::Binary { left, op: BinaryOp::Add, right, .. } => self.nonneg(left) && self.nonneg(right),
            _ => false,
        }
    }

    /// At the preheader `P` of versioned loop `V` (`cond`, `body`) whose rows are `plan` (slot, shape index, shape,
    /// view offset): the facts its fast copy may use, and the compares `P` makes for them (empty: none). Test-only
    /// mutants: `bndslot`, `bndguard`, `bndnnp`.
    pub(super) fn bnd_plan(&mut self, cond: Option<E>, body: &'static [S], plan: &[(usize, usize, i64, i32)]) -> Vec<Fact> {
        debug_assert!(
            self.bnd.p.is_empty() && self.bnd.nn.is_empty() && self.bnd.lets.is_empty() && self.bnd.recs.is_empty(),
            "a fast copy inside a fast copy"
        );
        let mut facts = Vec::new();
        if self.it.fast_off("boundselide") {
            return facts;
        }
        let [or, le, any_slot, guard, nnp, alias, white, any_decl] =
            ["bndor", "bndle", "bndslot", "bndguard", "bndnnp", "bndalias", "bndwhite", "bnddecl"].map(|n| mutant(self.it, n));
        let mut ps = Vec::new();
        pairs(cond, body, or, le, &mut ps);
        let mut js: Vec<&'static str> = Vec::new();
        for (j, n) in ps {
            let Some(Bind::Var(nid)) = self.lookup(n).cloned() else { continue };
            let Some(&(_, vslot)) = self.bnd.len.iter().find(|(v, _)| *v == nid) else { continue };
            for &(slot, idx, _, at) in plan {
                if slot != vslot && vslot != NO_SLOT && !any_slot {
                    continue;
                }
                if !js.contains(&j) {
                    js.push(j);
                }
                if self.bnd.p.iter().any(|q| q.n == nid && q.slot == slot && q.idx == idx) {
                    continue;
                }
                self.bnd.p.push(Len { n: nid, name: n, slot, idx });
                if !guard {
                    facts.push(Fact::Le(nid, at));
                }
            }
        }
        for j in js {
            if !nn_ok(j, cond, body, alias, white, &mut self.bnd.lets) {
                continue;
            }
            let Some(Bind::Var(jid)) = self.lookup(j).cloned() else { continue };
            if matches!(self.vars[jid].ty, Ty::Int(t) if !unsigned_repr(t)) && !self.bnd.nn.contains(&jid) {
                // F6: a live-in `j` the unit declared non-negative and has only incremented since, else no compare
                if !any_decl && !self.bnd.decl.iter().any(|d| d.0 == jid) {
                    continue;
                }
                self.bnd.nn.push(jid);
                if !nnp {
                    facts.push(Fact::NonNeg(jid));
                }
            }
        }
        facts
    }

    /// The conjunction of `facts` (at `P`, after the views were validated).
    pub(super) fn bnd_check(&mut self, facts: &[Fact]) -> Option<V> {
        let flags = MemFlags::trusted();
        let mut ok: Option<V> = None;
        for f in facts {
            let c = match *f {
                Fact::Le(n, at) => {
                    let len = self.b.ins().load(types::I64, flags, self.ctx, at + std::mem::offset_of!(RowView, len) as i32);
                    let x = self.b.use_var(self.vars[n].var);
                    self.b.ins().icmp(IntCC::UnsignedLessThanOrEqual, x, len)
                }
                Fact::NonNeg(j) => {
                    let x = self.b.use_var(self.vars[j].var);
                    self.b.ins().icmp_imm(IntCC::SignedGreaterThanOrEqual, x, 0)
                }
            };
            ok = Some(match ok {
                Some(o) => self.b.ins().band(o, c),
                None => c,
            });
        }
        ok
    }

    /// The fast copy is lowered (`ok`: completely): its facts end.
    pub(super) fn bnd_done(&mut self, ok: bool) {
        debug_assert!(!ok || self.bnd.recs.is_empty(), "a loop record outlived its loop");
        self.bnd.recs.clear();
        self.bnd.p.clear();
        self.bnd.nn.clear();
        self.bnd.lets.clear();
    }

    /// At the head of a `while` loop in a fast copy (its condition lowered): a record for each conjunct `j < n` that
    /// holds through the body up to the increment of `j` (proof, 1). Returns the mark `bnd_leave` restores. Test-only
    /// mutants: `bndor`, `bndle`, `bndcond`, `bnddefs`, `bndalias`, `bndboxed`.
    pub(super) fn bnd_enter(&mut self, cond: E, body: &'static [S]) -> usize {
        let mark = self.bnd.recs.len();
        if self.mode != Mode::Fast || self.bnd.p.is_empty() {
            return mark;
        }
        let [or, le, any_cond, defs, alias] = ["bndor", "bndle", "bndcond", "bnddefs", "bndalias"].map(|n| mutant(self.it, n));
        let mut cs = Vec::new();
        conjuncts(cond, or, &mut cs);
        for (k, c) in cs.iter().enumerate() {
            let Some((j, n)) = pair(c, le) else { continue };
            // F2: a conjunct evaluated after `j < n` must not be able to change `j`
            if !any_cond && cs[k + 1..].iter().any(|e| calls(e)) {
                continue;
            }
            let inc = find_inc(body, j, true, false);
            let scan = Scan { name: j, inc, defs: !defs, alias: !alias };
            if !(scan.expr(cond) && scan.block(body)) {
                continue;
            }
            let (Some(Bind::Var(jid)), Some(Bind::Var(nid))) = (self.lookup(j).cloned(), self.lookup(n).cloned()) else { continue };
            let Ty::Int(t) = self.vars[jid].ty else { continue };
            if !self.unshared(jid, "bndboxed") {
                continue;
            }
            let inc = inc.map_or(0, |s| s as *const _ as usize);
            self.bnd.recs.push(Rec { j: jid, n: nid, n_name: n, inc, active: true, unsigned: unsigned_repr(t) });
        }
        mark
    }

    pub(super) fn bnd_leave(&mut self, mark: usize) {
        self.bnd.recs.truncate(mark);
    }

    /// Statement `s` is about to be lowered: the records it increments end (test-only mutant `bndtop`: they go on).
    pub(super) fn bnd_stmt(&mut self, s: S) {
        if self.bnd.recs.is_empty() || mutant(self.it, "bndtop") {
            return;
        }
        let key = s as *const _ as usize;
        for r in &mut self.bnd.recs {
            if r.inc == key {
                r.active = false;
            }
        }
    }

    /// A row access (or a hoisted index) with index variable `var` into the row of `slot` and shape index `idx`, in a
    /// fast copy: `var <u L` is proved (proof, 1-3), so the check is left out. Test-only mutant `bndname`.
    pub(super) fn bnd_elide(&mut self, var: usize, slot: usize, idx: usize) -> bool {
        if self.mode != Mode::Fast {
            return false;
        }
        let name = mutant(self.it, "bndname");
        let b = &self.bnd;
        let proved = b.recs.iter().any(|r| {
            r.active
                && r.j == var
                && (r.unsigned || b.nn.contains(&var))
                && b.p.iter().any(|q| (q.n == r.n || (name && q.name == r.n_name)) && q.slot == slot && q.idx == idx)
        });
        if proved {
            debug_assert!(!self.hrows.is_empty(), "a bounds check elided outside a fast copy");
            self.bnd.elided = true;
        }
        proved
    }

    /// `bnd_elide` for an index hoisted to a loop's preheader (test-only mutant `bndhoist`: any).
    pub(super) fn bnd_elide_hoisted(&mut self, var: usize, slot: usize, idx: usize) -> bool {
        if self.mode == Mode::Fast && mutant(self.it, "bndhoist") {
            self.bnd.elided = true;
            return true;
        }
        self.bnd_elide(var, slot, idx)
    }

    /// The oracle of an elided check (debug builds): leave with `internal: bounds` when `i >=u len`, before the access.
    pub(super) fn bounds_oracle(&mut self, i: V, len: V) {
        if !cfg!(debug_assertions) {
            return;
        }
        let oob = self.b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, i, len);
        let (trap, cont) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(oob, trap, &[], cont, &[]);
        self.b.switch_to_block(trap);
        self.b.seal_block(trap);
        // called directly, not through `Lo::call`: the trap is no helper call of the fast copy (`note_call`)
        let sig = self.helper("bounds_trap", 0, false);
        let callee = self.b.ins().iconst(self.ptr, rt::bounds_trap as *const () as usize as i64);
        self.b.ins().call_indirect(sig, callee, &[self.ctx]);
        self.exit_now(false);
        self.b.switch_to_block(cont);
        self.b.seal_block(cont);
    }
}

/// `c` is `j < n` of two different names (test-only mutant `le`: `j <= n` too).
fn pair(c: E, le: bool) -> Option<(&'static str, &'static str)> {
    let Expression::Binary { left: Expression::Identifier { name: j, .. }, op, right: Expression::Identifier { name: n, .. }, .. } = c else { return None };
    ((*op == BinaryOp::Lt || (le && *op == BinaryOp::Le)) && j != n).then_some((j.as_str(), n.as_str()))
}

/// The `j < n` conjuncts of `cond` and of every `while` condition in `body`, at any depth.
fn pairs(cond: Option<E>, body: &'static [S], or: bool, le: bool, out: &mut Vec<(&'static str, &'static str)>) {
    if let Some(c) = cond {
        let mut cs = Vec::new();
        conjuncts(c, or, &mut cs);
        out.extend(cs.into_iter().filter_map(|c| pair(c, le)));
    }
    for s in body {
        match s {
            Statement::While { condition, body, .. } => pairs(Some(condition), body, or, le, out),
            Statement::For { body, .. } => pairs(None, body, or, le, out),
            Statement::If { then_block, else_block, .. } => {
                pairs(None, then_block, or, le, out);
                if let Some(b) = else_block.as_deref() {
                    pairs(None, b, or, le, out);
                }
            }
            _ => {}
        }
    }
}

/// `e` may call something (anything but names, literals, operators, fields, indexes and casts).
fn calls(e: E) -> bool {
    match e {
        Expression::Literal { .. } | Expression::Identifier { .. } => false,
        Expression::Binary { left, right, .. } => calls(left) || calls(right),
        Expression::Unary { operand, .. } => calls(operand),
        Expression::FieldAccess { object, .. } | Expression::Cast { expr: object, .. } => calls(object),
        Expression::Index { object, index, .. } => calls(object) || calls(index),
        _ => true,
    }
}

/// Every definition in `cond` and `body` of a variable named `j` is a `let` (collected into `lets`) or `j += c` /
/// `j = j + c` with `c` a positive literal, and `j` is never handed out (proof, 3; test-only mutants `bndwhite`: any
/// assignment, `bndalias`).
fn nn_ok(j: &'static str, cond: Option<E>, body: &'static [S], alias: bool, white: bool, lets: &mut Vec<usize>) -> bool {
    let nn = Nn { scan: Scan { name: j, inc: None, defs: true, alias: !alias }, any: white };
    let mut found = Vec::new();
    let ok = cond.is_none_or(|c| nn.scan.expr(c)) && nn.block(body, &mut found);
    if ok {
        lets.extend(found);
    }
    ok
}

/// `s`'s own part (a block statement's head; the statements of its blocks are lowered one by one) neither defines
/// the variable named `j` but by a `let` or a whitelisted increment nor hands it out (F6).
fn defs_ok(s: S, j: &'static str) -> bool {
    let nn = Nn { scan: Scan { name: j, inc: None, defs: true, alias: true }, any: false };
    match s {
        Statement::If { condition, .. } | Statement::While { condition, .. } => nn.scan.expr(condition),
        Statement::For { pattern, iterable, .. } => nn.scan.pattern(pattern) && nn.scan.expr(iterable),
        _ => nn.stmt(s, &mut Vec::new()),
    }
}

struct Nn {
    scan: Scan,
    any: bool,
}

impl Nn {
    fn block(&self, list: &'static [S], lets: &mut Vec<usize>) -> bool {
        list.iter().all(|s| self.stmt(s, lets))
    }

    fn stmt(&self, s: S, lets: &mut Vec<usize>) -> bool {
        let j = self.scan.name;
        match s {
            Statement::Let { pattern, value, else_block: None, .. } => {
                match pattern {
                    Pattern::Identifier(n) | Pattern::MutBinding(n) if n == j => lets.push(s as *const _ as usize),
                    p if !self.scan.pattern(p) => return false,
                    _ => {}
                }
                self.scan.expr(value)
            }
            Statement::Assignment { target, value, .. } => {
                let names_j = matches!(target, Expression::Identifier { name, .. } if name == j);
                (!names_j || self.any || inc_step(s, j, true).is_some()) && self.scan.expr(target) && self.scan.expr(value)
            }
            Statement::Expression { expr, .. } => self.scan.expr(expr),
            Statement::If { condition, then_block, else_block, .. } => {
                self.scan.expr(condition) && self.block(then_block, lets) && else_block.as_deref().is_none_or(|b| self.block(b, lets))
            }
            Statement::While { condition, body, .. } => self.scan.expr(condition) && self.block(body, lets),
            Statement::For { pattern, iterable, body, .. } => self.scan.pattern(pattern) && self.scan.expr(iterable) && self.block(body, lets),
            Statement::Break { value, .. } | Statement::Return { value, .. } => value.is_none_or(|v| self.scan.expr(v)),
            Statement::Continue { .. } => true,
            _ => false,
        }
    }
}
