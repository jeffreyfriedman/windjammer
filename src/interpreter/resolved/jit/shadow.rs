//! Shadow stores of an inlined step call's variables (inline-exit attempt 1, `WJ_JIT_INLINE_STEP` only).
//!
//! An exit inside an inlined call records the callee's variables in scope (`lower::CalleeExit`) so that resuming
//! inside the callee can rebuild its frame. Storing them in the exit block itself (stage 1) keeps every one of them
//! live up to every exit, which lengthens their live ranges across the whole callee. Here each definition of a callee
//! variable (its `let`, an assignment, a parameter binding) stores the value to the variable's own spill-buffer slot
//! where it is made, and the exit stores nothing of the callee's.
//!
//! Which stores stay is decided by reaching definitions, not by position: after lowering, a gen/kill dataflow over the
//! finished function's blocks finds, for every exit with a callee part, the stores of each callee variable in scope
//! that can reach it; every other store is removed. Liveness is not used: a trap prints every local of the failing
//! frame, so a value that is never read again is still needed at an exit.
//!
//! - Slots are per activation: every variable has its own spill-buffer index (`Lo::new_var`), and two calls inlined
//!   at two sites bind distinct variables.
//! - A variable bound before a callee loop and defined inside it also gets a candidate store at each back edge
//!   (`back_stores`). It stays only when two or more definitions, or a conditional one, reach that back edge; a single
//!   unconditional definition reaching it already holds the value, and the candidate is dropped.
//! - Debug builds, and release builds with the test switch `WJ_JIT_SHADOW_CHECK` (off by default), check every exit
//!   with a callee part (`check`; the `shadowcheck` counter): the exit block also writes the values the variables have
//!   at the exit (`Lo::use_var`) next to the buffer, and `osr::execute` compares the two before anything else,
//!   panicking with `internal: shadow store mismatch: <name>` on a difference.
//!
//! Mutants (debug builds): `dropstore` leaves out the store of every assignment (the `let`'s stays), `reuseslot` gives
//! each callee variable after the first the slot of the one bound before it, `dropkeptb` removes every assignment's
//! store that pass B's prune keeps. Only the check kills them: nothing reads a callee slot yet (an exit with a callee
//! part resumes before the call or fails loudly), so no program output can differ. Before resuming inside the callee
//! uses the slots, each must be killed by output (docs/design/interp-soundness/inline-exit.md).

use super::lower::{Exit, Lo, ParamKind, Plan, ScopeKind};
use cranelift_codegen::entity::EntityRef;
use cranelift_codegen::flowgraph::ControlFlowGraph;
use cranelift_codegen::ir::{types, Block, Function, Inst, InstBuilder, MemFlags, Value as V};
use std::collections::HashMap;

/// What made a shadow store.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    /// A binding: a `let`, a parameter, a `for` counter or loop variable.
    Let,
    /// An assignment (`set_var`).
    Assign,
    /// A candidate at a callee loop's back edge.
    Back,
}

/// One shadow store as emitted (all of them are emitted; `prune` removes those no exit needs).
pub(super) struct Store {
    inst: Inst,
    block: Block,
    var: usize,
    kind: Kind,
    /// The source line of the statement that made it (`WJ_JIT_DEBUG` only).
    line: Option<usize>,
}

/// A callee loop being lowered: the stores made before its head and the variables bound before it.
#[derive(Clone, Copy)]
pub(super) struct ShadowLoop {
    stores: usize,
    vars: usize,
}

impl Lo<'_, '_> {
    /// After `def(id, v)`: inside an inlined step call, store a callee variable's new value to its slot.
    pub(super) fn shadow_def(&mut self, id: usize, v: V, assign: bool) {
        match self.callee_first {
            Some(first) if id >= first => {}
            _ => return,
        }
        if assign && self.it.mutant("dropstore") {
            return;
        }
        self.shadow_store(id, v, if assign { Kind::Assign } else { Kind::Let });
    }

    fn shadow_store(&mut self, id: usize, v: V, kind: Kind) {
        let Some(block) = self.b.current_block() else { return };
        let x = self.to_bits(v, self.vars[id].ty);
        let first = self.callee_first.unwrap_or(id);
        let at = if id > first && self.it.mutant("reuseslot") { id - 1 } else { id };
        let inst = self.b.ins().store(MemFlags::trusted(), x, self.buf, (at * 8) as i32);
        let line = match self.it.jit_debug {
            true => self.path.last().and_then(|l| l.list.get(l.idx).copied()).and_then(crate::interpreter::resolved::osr::loc).map(|l| l.line),
            false => None,
        };
        self.shadow.push(Store { inst, block, var: id, kind, line });
    }

    /// At the head of a loop: `Some` inside an inlined step call (its back edges get candidate stores).
    pub(super) fn shadow_loop(&self) -> Option<ShadowLoop> {
        self.callee_first.map(|_| ShadowLoop { stores: self.shadow.len(), vars: self.vars.len() })
    }

    /// At a back edge of loop `l`: a candidate store of each callee variable bound before the loop and defined in it.
    pub(super) fn back_stores(&mut self, l: Option<ShadowLoop>) {
        let (Some(l), Some(first)) = (l, self.callee_first) else { return };
        let mut vs: Vec<usize> = self.shadow[l.stores..].iter().filter(|s| s.kind != Kind::Back && (first..l.vars).contains(&s.var)).map(|s| s.var).collect();
        vs.sort_unstable();
        vs.dedup();
        for v in vs {
            let x = self.b.use_var(self.vars[v].var);
            self.shadow_store(v, x, Kind::Back);
        }
    }

    /// Debug builds, at the start of exit `id`'s body (before the poison check): the values the callee's variables
    /// have here, at `base + index`, and the exit's number plus one at `2 * base` (`check`).
    pub(super) fn shadow_oracle(&mut self, id: usize) {
        let base = self.shadow_base;
        let Some(c) = self.exits[id].callee.as_ref() else { return };
        let (spills, params) = (c.spills.clone(), c.scope_params.clone());
        for sp in spills.iter() {
            let x = self.b.use_var(self.vars[sp.buf].var);
            let x = self.to_bits(x, sp.ty);
            self.b.ins().store(MemFlags::trusted(), x, self.buf, ((base + sp.buf) * 8) as i32);
        }
        // the parameter table's values the callee's variables do not cover (a mutated struct's fields are the caller's)
        let own: Vec<(usize, super::kinds::Ty)> = params.iter().flat_map(|p| p.cells.iter().copied()).filter(|(b, _)| !spills.iter().any(|sp| sp.buf == *b)).collect();
        for (b, t) in own {
            let x = self.b.use_var(self.vars[b].var);
            let x = self.to_bits(x, t);
            self.b.ins().store(MemFlags::trusted(), x, self.buf, ((base + b) * 8) as i32);
        }
        let k = self.b.ins().iconst(types::I64, id as i64 + 1);
        self.b.ins().store(MemFlags::trusted(), k, self.buf, (2 * base * 8) as i32);
    }
}

/// Bit sets over the stores, one per block.
struct Sets {
    words: usize,
    bits: Vec<u64>,
}

impl Sets {
    fn new(blocks: usize, words: usize) -> Sets {
        Sets { words, bits: vec![0; blocks * words] }
    }

    fn row(&self, b: usize) -> &[u64] {
        &self.bits[b * self.words..(b + 1) * self.words]
    }
}

fn set(row: &mut [u64], i: usize) {
    row[i / 64] |= 1 << (i % 64);
}

fn has(row: &[u64], i: usize) -> bool {
    row[i / 64] & (1 << (i % 64)) != 0
}

/// Reaching definitions over the finished function, counting store `i` as a definition when `def(i)`: the stores
/// that reach the start of each block (by block index).
fn reaching(func: &Function, cfg: &ControlFlowGraph, stores: &[Store], by_block: &[Vec<usize>], var_bits: &HashMap<usize, Vec<u64>>, def: &dyn Fn(usize) -> bool) -> Sets {
    let words = stores.len().div_ceil(64);
    let nb = by_block.len();
    // gen: the last definition of each variable in the block; kill: every definition of a variable it defines
    let (mut gens, mut kill) = (Sets::new(nb, words), Sets::new(nb, words));
    for (b, list) in by_block.iter().enumerate() {
        let mut last: HashMap<usize, usize> = HashMap::new();
        for &i in list.iter().filter(|&&i| def(i)) {
            last.insert(stores[i].var, i);
        }
        for (v, i) in last {
            set(&mut gens.bits[b * words..(b + 1) * words], i);
            for (k, w) in var_bits[&v].iter().enumerate() {
                kill.bits[b * words + k] |= w;
            }
        }
    }
    let (mut inn, mut out) = (Sets::new(nb, words), Sets::new(nb, words));
    let order: Vec<Block> = func.layout.blocks().collect();
    let mut changed = true;
    let mut acc = vec![0u64; words];
    while changed {
        changed = false;
        for &blk in &order {
            let b = blk.index();
            acc.iter_mut().for_each(|w| *w = 0);
            for p in cfg.pred_iter(blk) {
                for (a, w) in acc.iter_mut().zip(out.row(p.block.index())) {
                    *a |= w;
                }
            }
            inn.bits[b * words..(b + 1) * words].copy_from_slice(&acc);
            for k in 0..words {
                let o = gens.bits[b * words + k] | (acc[k] & !kill.bits[b * words + k]);
                if out.bits[b * words + k] != o {
                    out.bits[b * words + k] = o;
                    changed = true;
                }
            }
        }
    }
    inn
}

/// Remove every shadow store no exit with a callee part can be reached by (`exits`: each exit block and its exit
/// number). `debug` (`WJ_JIT_DEBUG`, the pass name): print what stays. `drop_assign`: mutant `dropkeptb` (pass B
/// only) also removes every kept assignment's store.
pub(super) fn prune(func: &mut Function, stores: &[Store], exits: &[(Block, usize)], plan_exits: &[Exit], debug: Option<&str>, drop_assign: bool) {
    if stores.is_empty() {
        return;
    }
    let words = stores.len().div_ceil(64);
    let nb = func.dfg.num_blocks();
    let mut by_block = vec![Vec::new(); nb];
    let mut var_bits: HashMap<usize, Vec<u64>> = HashMap::new();
    for (i, s) in stores.iter().enumerate() {
        by_block[s.block.index()].push(i);
        set(var_bits.entry(s.var).or_insert_with(|| vec![0; words]), i);
    }
    let cfg = ControlFlowGraph::with_function(func);
    // a back-edge candidate stays only when two or more definitions, or a conditional one, reach it
    let first = reaching(func, &cfg, stores, &by_block, &var_bits, &|i| stores[i].kind != Kind::Back);
    let mut keep_back = vec![false; stores.len()];
    for (i, s) in stores.iter().enumerate().filter(|(_, s)| s.kind == Kind::Back) {
        let list = &by_block[s.block.index()];
        let at = list.iter().position(|&j| j == i).unwrap_or(0);
        let before = list[..at].iter().rev().find(|&&j| stores[j].kind != Kind::Back && stores[j].var == s.var);
        keep_back[i] = before.is_none() && first.row(s.block.index()).iter().zip(&var_bits[&s.var]).map(|(a, b)| (a & b).count_ones()).sum::<u32>() > 1;
    }
    let inn = reaching(func, &cfg, stores, &by_block, &var_bits, &|i| stores[i].kind != Kind::Back || keep_back[i]);
    let mut need = vec![0u64; words];
    for (blk, id) in exits {
        let Some(c) = &plan_exits[*id].callee else { continue };
        let row = inn.row(blk.index());
        for sp in &c.spills {
            let Some(vb) = var_bits.get(&sp.buf) else { continue };
            for k in 0..words {
                need[k] |= row[k] & vb[k];
            }
        }
    }
    let mut kept = Vec::new();
    for (i, s) in stores.iter().enumerate() {
        if has(&need, i) && !(drop_assign && s.kind == Kind::Assign) {
            kept.push(i);
        } else {
            func.layout.remove_inst(s.inst);
        }
    }
    if let Some(pass) = debug {
        let mut names: HashMap<usize, &str> = HashMap::new();
        for c in plan_exits.iter().filter_map(|e| e.callee.as_ref()) {
            for (sp, n) in c.spills.iter().zip(&c.names) {
                names.insert(sp.buf, *n);
            }
        }
        let list: Vec<String> = kept
            .iter()
            .map(|&i| {
                let s = &stores[i];
                let kind = match s.kind {
                    Kind::Let => "let",
                    Kind::Assign => "assign",
                    Kind::Back => "back",
                };
                format!("{}@{}:{}", names.get(&s.var).copied().unwrap_or("?").replace('\0', ""), s.line.unwrap_or(0), kind)
            })
            .collect();
        eprintln!("[jit] shadow stores ({pass}): {} of {} kept: {}", kept.len(), stores.len(), list.join(" "));
    }
}

/// Debug builds and `WJ_JIT_SHADOW_CHECK`, in `osr::execute` before the poison check: every callee variable of the
/// exit taken has its shadow store's value (the exit block wrote the variables' values at `plan.shadow + index`;
/// `Lo::shadow_oracle`), no variable of a nested frame is listed, and the parameter table rebuilds each parameter as
/// the exit's oracle holds it: the cell's variable and type are found again from the callee's parameter scope at the exit
/// (`Lo::callee_exit`), not copied from the table. `None`: the exit taken has no callee part (it was not checked). `Some(n)`: it was, and
/// `n` table cells were compared (the `paramcheck` counter adds `n`).
pub(crate) fn check(plan: &Plan, buf: &[i64]) -> Option<usize> {
    let base = plan.shadow;
    if base == 0 || buf[2 * base] == 0 {
        return None;
    }
    let c = plan.exits[(buf[2 * base] - 1) as usize].callee.as_ref()?;
    // a nested frame's variable among the callee's (mutant `inlpurepath`)
    for (nb, name) in &c.nested {
        if c.spills.iter().any(|sp| sp.buf == *nb) {
            panic!("internal: callee exit lists a nested frame's variable: {}", name.replace('\0', ""));
        }
    }
    for (sp, name) in c.spills.iter().zip(&c.names) {
        if buf[sp.buf] != buf[base + sp.buf] {
            panic!("internal: shadow store mismatch: {}", name.replace('\0', ""));
        }
    }
    // the parameter table against the callee's parameter scope: exactly one entry per declared parameter, of the matching
    // kind and with the same cells (field by field for a struct); an entry that matches no parameter is an error too
    for sp in &c.scope_params {
        if sp.kind == ScopeKind::Missing {
            panic!("internal: callee parameter `{}` is not bound in the callee's parameter scope", sp.name);
        }
        let entries: Vec<_> = c.params.iter().filter(|e| e.name == sp.name).collect();
        let [e] = entries.as_slice() else {
            if entries.is_empty() {
                panic!("internal: parameter table has no entry for parameter `{}`", sp.name);
            }
            panic!("internal: parameter table has {} entries for parameter `{}`", entries.len(), sp.name);
        };
        let kind_ok = match sp.kind {
            ScopeKind::Var => matches!(e.kind, ParamKind::ByValue | ParamKind::Place),
            ScopeKind::Struct => e.kind == ParamKind::MutStruct,
            ScopeKind::Handle => matches!(e.kind, ParamKind::MutHandle | ParamKind::ReadHandle),
            ScopeKind::Missing => false,
        };
        if !kind_ok {
            panic!("internal: parameter table mismatch: `{}` is {:?} in the callee's scope but {:?} in the table", sp.name, sp.kind, e.kind);
        }
        if e.cells.len() != sp.cells.len() {
            panic!("internal: parameter table mismatch: `{}` has {} cells in the callee's scope but {} in the table", sp.name, sp.cells.len(), e.cells.len());
        }
        for (k, (own, real)) in e.cells.iter().zip(&sp.cells) {
            if k.buf != *own || k.ty != *real || buf[k.buf] != buf[base + own] {
                panic!("internal: parameter table mismatch: {} (cell {}: table {:?}, real {:?}, exit {:#x}, oracle {:#x})", sp.name, k.buf, k.ty, real, buf[k.buf], buf[base + own]);
            }
        }
    }
    for e in &c.params {
        if !c.scope_params.iter().any(|sp| sp.name == e.name) {
            panic!("internal: parameter table has an entry `{}` that matches no parameter of the callee", e.name);
        }
    }
    Some(c.params.iter().map(|p| p.cells.len()).sum())
}
