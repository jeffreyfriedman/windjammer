//! Lowering of a hot `while` or range `for` loop (a loop unit) to Cranelift IR: statements, variables and exits
//! (expressions are in `lower_expr.rs`).
//!
//! Locals the loop reads or writes are Cranelift variables while it runs; each carries the walker's
//! width tag statically (a tag that would differ between branches or iterations refuses the loop).
//! Every check (overflow, bounds, an element of another type...) branches to the exit of the
//! statement being lowered: the exit stores the variables in scope to the spill buffer and returns
//! its number, and `osr.rs` writes them back to their slots and resumes the closure engine at that
//! statement, which has done nothing yet. `break`, `continue` and `return` are exits too.
//!
//! Subset: `let` (identifier, scalar value), assignment and compound assignment to a scalar local,
//! to `v[i]`, `v[i].f` and `s.f`; `v.push(x)`; `if`/`else`; nested `while` and `for i in a..b`;
//! `break`, `continue`, `return`. Anything else refuses the loop (it keeps running in the closure
//! engine). A `for` loop's counter and end are hidden variables: an exit inside its body hands them
//! to the closure engine, which runs the remaining iterations.

use super::rt;
use super::kinds::{int_ok, unsigned_repr, Class, Shape, Ty};
use crate::interpreter::int::IntTy;
use crate::interpreter::engine::Interpreter;
use crate::interpreter::resolved::osr::{loc, Reg};
use crate::parser::{Expression, Pattern, Statement};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{types, AbiParam, Block, Function, InstBuilder, MemFlags, SigRef, Type as CTy, Value as V};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use std::collections::HashMap;

pub(super) type E = &'static Expression<'static>;
pub(super) type S = &'static Statement<'static>;
/// Where an exit resumes: the statement at `path.last()`, nested in the statements before it (an
/// empty path is the loop head).
pub(crate) type Path = Vec<Level>;

/// Statement `idx` of `list`. When the path goes on into the body of that statement and it is a
/// `for` loop, `for_` has the loop's counter state.
#[derive(Clone, Copy)]
pub(crate) struct Level {
    pub(crate) list: &'static [S],
    pub(crate) idx: usize,
    pub(crate) for_: Option<ForState>,
}

/// A `for` loop's counter and end (spill buffer indexes), width, and whether the end is included.
#[derive(Clone, Copy)]
pub(crate) struct ForState {
    pub(crate) counter: usize,
    pub(crate) end: usize,
    pub(crate) ty: IntTy,
    pub(crate) inclusive: bool,
}

/// The slot of a hidden variable (a `for` counter or end): never written back.
pub(crate) const NO_SLOT: usize = usize::MAX;

pub(crate) struct Exit {
    pub(crate) path: Path,
    /// Every variable in scope.
    pub(crate) spills: Vec<Spill>,
    /// `break`/`continue`/`return` or the loop's end, not a failed check.
    pub(crate) planned: bool,
    /// Left after a closure-run statement (`Plan::stmts`): the slots already hold the variables
    /// (nothing is written back) and the path names the statement after it.
    pub(crate) after: bool,
    /// Struct locals held as their fields (`lower_struct.rs`), rebuilt into their slots.
    pub(crate) structs: Vec<StructSpill>,
    /// Left an inlined call after it changed the program's state (`inline_step.rs`): the run fails loudly.
    pub(crate) poison: bool,
    /// An exit inside an inlined step call: what resuming inside the callee needs
    /// (docs/design/interp-soundness/inline-exit.md, the resume ticket). Recorded, not yet consumed (debug builds and
    /// `WJ_JIT_SHADOW_CHECK` check it: `shadow::check`).
    pub(crate) callee: Option<Box<CalleeExit>>,
}

/// The callee part of an exit inside an inlined step call. Its variables are in the spill buffer at every exit: each
/// definition that reaches the exit stored its value there (`shadow.rs`).
pub(crate) struct CalleeExit {
    /// The callee's variables in scope (its parameters bound to variables, its lets, its `for` counters); a slot is
    /// the callee frame's (`NO_SLOT` for a parameter or a hidden variable). The scopes of the callee only: a nested
    /// inlined helper's or method's are not here (`nested`).
    pub(crate) spills: Vec<Spill>,
    /// The name of each of `spills` (a struct local's for its fields; a hidden variable's starts with `\0`).
    pub(crate) names: Vec<&'static str>,
    /// One entry per parameter, in declaration order: how the callee's frame gets it back (`ParamEntry`).
    pub(crate) params: Vec<ParamEntry>,
    /// The same parameters as the callee's parameter scope holds them at the exit, found from the callee's declared
    /// parameter names and not from `params`: the oracle `shadow::check` compares the table with.
    pub(crate) scope_params: Vec<ScopeParam>,
    /// The variables of frames nested in the callee at the exit (an inlined helper's or method's), by buffer index
    /// and name. Never in `spills`: the shadow check asserts it (mutant `inlpurepath`).
    pub(crate) nested: Vec<(usize, &'static str)>,
}

/// How a parameter of an inlined step call is rebuilt in the callee's frame on resume.
#[derive(Clone)]
pub(crate) struct ParamEntry {
    pub(crate) name: &'static str,
    pub(crate) kind: ParamKind,
    /// The variables that hold its value (a scalar's one, a mutated struct's fields in declaration order); none for a
    /// handle (the walker's slot is the caller's).
    pub(crate) cells: Vec<ParamCell>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum ParamKind {
    /// A scalar passed by value: a frame variable of the callee.
    ByValue,
    /// A scalar the callee mutates: a frame variable copied in and out (the caller's variable, `Arg::Place`).
    Place,
    /// A vector, map or struct handle the callee mutates.
    MutHandle,
    /// A handle the callee only reads.
    ReadHandle,
    /// A struct local the callee mutates, held as its fields.
    MutStruct,
}

/// One value of a parameter: the buffer index the table reads and the type it rebuilds it as (the shadow check
/// compares them with the callee's scope; the mutants `inlstructfield`, `inlwidth` and `inlf32as64` change them).
#[derive(Clone, Copy)]
pub(crate) struct ParamCell {
    pub(crate) buf: usize,
    pub(crate) ty: Ty,
}

/// What the callee's parameter scope binds a parameter name to.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum ScopeKind {
    /// A scalar variable (`ParamKind::ByValue` or `Place`): one cell.
    Var,
    /// A struct local held as its fields (`ParamKind::MutStruct`): one cell per field, in declaration order.
    Struct,
    /// A handle (`ParamKind::MutHandle` or `ReadHandle`): no cell.
    Handle,
    /// The callee declares the parameter but its parameter scope does not bind it: an internal error that
    /// `shadow::check` reports (never silently skipped).
    Missing,
}

/// One declared parameter of the inlined callee, as its scope binds it at an exit: the variable and type of each cell.
#[derive(Clone)]
pub(crate) struct ScopeParam {
    pub(crate) name: &'static str,
    pub(crate) kind: ScopeKind,
    pub(crate) cells: Vec<(usize, Ty)>,
}

/// A struct local machine code keeps as one variable per field: written back as a struct value.
#[derive(Clone)]
pub(crate) struct StructSpill {
    pub(crate) slot: usize,
    pub(crate) fresh: bool,
    pub(crate) name: std::rc::Rc<str>,
    pub(crate) copy: bool,
    /// (field name, spill buffer index, type), in declaration order.
    pub(crate) fields: Vec<(std::rc::Rc<str>, usize, Ty)>,
}

/// A statement outside the machine-code subset run by its closure code from inside machine code:
/// the variables in scope go to their slots before it runs and come back after.
pub(crate) struct StmtRun {
    pub(crate) stmt: S,
    pub(crate) spills: Vec<Spill>,
    pub(crate) structs: Vec<StructSpill>,
    /// A native call (`rt::call_unit`, `WJ_JIT_INLINE_STEP`): the statement is a call of a function that can be a
    /// function unit, run through the closure compiler's own call site; it counts as machine code.
    pub(crate) call: Option<std::rc::Rc<crate::interpreter::resolved::osr::CallReg>>,
}

/// A variable an exit writes back: its spill buffer index, slot and type; `fresh` for a `let` of the
/// loop (a boxed one gets a new walker slot, as its binding would).
#[derive(Clone, Copy)]
pub(crate) struct Spill {
    pub(crate) buf: usize,
    pub(crate) slot: usize,
    pub(crate) ty: Ty,
    pub(crate) fresh: bool,
}

/// What the analysis pass learned about one statement loop (keyed by the address of its body; `hoist` in docs/design/interp-soundness/hoist.md).
#[derive(Default)]
pub(crate) struct LoopInfo {
    /// Some helper that can clear views or mutate vec/struct storage is called inside it.
    pub(crate) unsafe_: bool,
    /// The rows (local slot, shape) it reads or writes through views.
    pub(crate) rows: Vec<(usize, Shape)>,
    /// Index variables of its row accesses: (row slot, row shape, variable name, variable walker slot).
    pub(crate) cands: Vec<(usize, Shape, &'static str, usize)>,
    /// Walker slots of the variables defined (assigned, bound) anywhere inside it.
    pub(crate) defs: Vec<usize>,
    /// Slots of the vectors a pure-helper inline guards inside it (`rt::vec_bind_ok`; `hoist.rs::vec_guard`).
    pub(crate) vbind: Vec<usize>,
}

impl LoopInfo {
    /// The guarded vector slots whose guard may run once per run of this loop: no helper in it can change a vector
    /// (`!unsafe_`: no closure-run statement, no storing or retagging helper) and no variable it defines has the slot.
    /// Test-only mutant `vbindany` (debug builds) ignores both facts.
    pub(crate) fn guards(&self, any: bool) -> impl Iterator<Item = usize> + '_ {
        self.vbind.iter().copied().filter(move |s| any || (!self.unsafe_ && !self.defs.contains(s)))
    }
}

pub(crate) type Info = HashMap<usize, LoopInfo>;

/// Which lowering pass this is.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode {
    /// The ordinary lowering (also the slow copy of a versioned loop).
    Plain,
    /// The ordinary lowering, recording `Info`.
    Analyze,
    /// Like `Plain`, but a loop `Info` calls safe with rows is lowered twice (fast copy, slow copy).
    Version,
    /// Inside the fast copy: row accesses use the preheader's views.
    Fast,
}

/// A row validated at a versioned loop's preheader: its table address and length (SSA values of the preheader).
pub(super) struct HRow {
    pub(super) slot: usize,
    pub(super) idx: usize,
    pub(super) len: V,
    pub(super) tbl: V,
}

/// The field-array address of element `var` of a row, computed at a loop's preheader (`bad`: the index is out of range;
/// `None`: proved in range, `bounds_elide.rs`).
pub(super) struct HIdx {
    pub(super) slot: usize,
    pub(super) idx: usize,
    pub(super) var: usize,
    pub(super) bad: Option<V>,
    pub(super) fields: V,
}

/// Helpers that never clear a row view or mutate vec/struct storage. `vec_bind_ok` (the pure inline's vector guard) only
/// reads the slot (`with_slot` + `peek`): docs/design/interp-soundness/inline-step.md, "Hoisted vector guard".
// index_set is deliberately absent and adding it is an EQUIVALENT mutant (docs/design/interp-soundness/hoist.md 7): whole-element stores
// are closure-run statements (run_stmt, the disqualified case), and the stores that do call it (narrow-scalar and packed
// slow paths) only clear row keys (tables stay allocated) of vecs that are never row vecs, so a hoisted loop stays valid.
pub(super) const SAFE_CALLS: [&str; 11] = ["index_get", "index_field_get", "index_nested_get", "field_get", "len", "map_get", "int_op", "fmod", "round", "row_build", "vec_bind_ok"];

pub(crate) struct Plan {
    /// Scalars read from their slots at entry: (spill buffer index, slot, type).
    pub(crate) live: Vec<(usize, usize, Ty)>,
    /// Struct locals read field by field at entry (their field spill indexes and types).
    pub(crate) live_structs: Vec<StructSpill>,
    /// The unit inlines method calls (entry checks the stack has room for the frames they stand for).
    pub(crate) inlines: bool,
    /// The unit inlines a call statement (`WJ_JIT_INLINE_STEP`, the `stepinline` counter).
    pub(crate) stepinl: bool,
    /// The inlined call statement has an early `return` lowered as a jump to its end (the `inlreturn` counter).
    pub(crate) retinl: bool,
    /// The unit inlines a pure helper call in expression position (`inline_pure.rs`, the `inlinepure` counter).
    pub(crate) pureinl: bool,
    /// A loop counter's increment has no overflow check (`ovf_elide.rs`, the `ovfelide` counter).
    pub(crate) ovfelide: bool,
    /// A row bounds check was left out (`bounds_elide.rs`, the `boundselide` counter).
    pub(crate) boundselide: bool,
    /// A loop counter's `j + 1` before its increment has no overflow check (`ovf_elide.rs`, the `nextelide` counter).
    pub(crate) nextelide: bool,
    /// A pure inline's vector guard runs once per run of a loop that keeps the vector invariant (the `vbindhoist` counter).
    pub(crate) vbindhoist: bool,
    /// An inlined step call binds an expression argument (the `inlargexpr` counter).
    pub(crate) argexpr: bool,
    /// An inlined step call binds a parameter the callee mutates (the `inlmutparam` counter).
    pub(crate) mutparam: bool,
    /// The unit has f32 operations (the `f32units` counter).
    pub(crate) f32ops: bool,
    /// The unit uses a loaded f32 cell as known rounded (the `f32cellround` counter).
    pub(crate) f32cell: bool,
    /// A `for` unit: the spill buffer index of its counter (the end follows it), filled at entry.
    pub(crate) counter: Option<usize>,
    pub(crate) exits: Vec<Exit>,
    pub(crate) stmts: Vec<StmtRun>,
    pub(crate) nbuf: usize,
    /// Debug builds or `WJ_JIT_SHADOW_CHECK`, a unit with an exit inside an inlined step call: where the exit's own values of the callee's
    /// variables start in the spill buffer (`shadow::check`); 0 otherwise.
    pub(crate) shadow: usize,
    /// The shapes row views are built for (`rows.rs`; machine code passes their addresses).
    pub(crate) row_shapes: Vec<Box<super::rows::RowPlan>>,
}

#[derive(Clone)]
pub(super) enum Bind {
    Var(usize),
    Handle(usize, Class),
    /// A struct local held as its fields (`Lo::vstructs`).
    Struct(usize),
}

pub(super) struct Var {
    pub(super) var: Variable,
    pub(super) slot: usize,
    pub(super) ty: Ty,
    /// Bound by a `let` of the loop (not a local the loop was entered with).
    fresh: bool,
}

/// A lowered value; `k` is its value when it is an integer constant. `r32`: a float known to be unchanged by the
/// f32 rounding `x as f32 as f64`, bit for bit (an f32 operation's result, a constant folded to f32, an f32 cell read
/// through a row view), so an f32 operation does not round it again as an operand
/// (docs/design/interp-soundness/f32-scalars.md, f32-cell-rounded.md).
#[derive(Clone, Copy)]
pub(super) struct Val {
    pub(super) v: V,
    pub(super) ty: Ty,
    pub(super) k: Option<i64>,
    pub(super) r32: bool,
}

impl Val {
    pub(super) fn of(v: V, ty: Ty) -> Val {
        Val { v, ty, k: None, r32: false }
    }

    /// An f32 value whose carrier is known rounded.
    pub(super) fn f32(v: V) -> Val {
        Val { v, ty: Ty::Flt(crate::interpreter::value::FloatTy::F32), k: None, r32: true }
    }
}

pub(super) struct Lo<'a, 'i> {
    pub(super) b: FunctionBuilder<'a>,
    pub(super) it: &'i mut Interpreter,
    reg: &'i Reg,
    pub(super) ctx: V,
    pub(super) buf: V,
    pub(super) ptr: CTy,
    scopes: Vec<Vec<(&'static str, Bind)>>,
    pub(super) vars: Vec<Var>,
    pub(super) vstructs: Vec<super::lower_struct::VStruct>,
    /// Scope index where each inlined call's names begin (a callee sees only its own).
    pub(super) frames: Vec<usize>,
    pub(super) inlines: bool,
    /// Some f32 operation was lowered (the `f32units` counter).
    pub(super) f32ops: bool,
    /// Some f32 row cell was loaded as known rounded (the `f32cellround` counter).
    pub(super) f32cell: bool,
    pub(super) path: Path,
    pub(super) exits: Vec<Exit>,
    /// The exit block of each statement being lowered (innermost last), created on first use.
    stmt_exit: Vec<Option<Block>>,
    /// Exit blocks whose bodies are emitted at the end: (block, exit number).
    pub(super) pending: Vec<(Block, usize)>,
    sigs: HashMap<&'static str, SigRef>,
    /// The innermost construct that refused the loop (`WJ_JIT_DEBUG`).
    pub(super) why: Option<String>,
    /// The loops being lowered, innermost last (targets of `break` / `continue`).
    pub(super) loops: Vec<LoopCtx>,
    /// The unit loop's label.
    unit_label: Option<&'static str>,
    stmts: Vec<StmtRun>,
    /// `&&`/`||` blocks opened and not yet joined (a statement that fails inside one cannot fall back).
    pub(super) open_joins: usize,
    /// Statements lowered to machine code (`stmts` holds those run by their closure code).
    pub(super) natives: usize,
    /// Row view shapes (`Plan::row_shapes`) with the slot each is for.
    pub(super) row_shapes: Vec<(usize, Box<super::rows::RowPlan>)>,
    pub(super) mode: Mode,
    pub(super) info: Info,
    /// Analyze: the statement loops being lowered (their `Info` keys), innermost last.
    pub(super) active: Vec<(usize, LoopInfo)>,
    /// Analyze: lowering the slow closure of a row access (the fast copy has none).
    pub(super) in_row_slow: bool,
    pub(super) hrows: Vec<HRow>,
    pub(super) hidx: Vec<HIdx>,
    /// Pass B: the vector guards checked once per run of an enclosing loop: (slot, flag "checked in this run").
    pub(super) vcache: Vec<(usize, Variable)>,
    /// A guard used `vcache` (`Plan::vbindhoist`).
    pub(super) vbindhoist: bool,
    /// Fast copy: something the soundness argument excludes was emitted (the whole pass is abandoned).
    pub(super) broken: bool,
    /// The unit has a push-only loop that pushes: every helper call flushes a pending push length (`call`).
    pub(super) pushfunnel: bool,
    /// The registry of the call being inlined into the loop (`inline_step.rs`), and that call's state.
    pub(super) inl_reg: Option<std::rc::Rc<Reg>>,
    pub(super) inl: Option<super::inline_step::Inl>,
    /// Exits inside an inlined call and the variable telling whether the call has changed the program's state yet.
    pub(super) exit_dirty: HashMap<usize, Variable>,
    /// A call statement was inlined (`Plan::stepinl`); one failed to (its statement must not run in the closures).
    pub(super) stepinl: bool,
    /// An inlined call's `return` was lowered as a jump to the call's end (`Plan::retinl`).
    pub(super) retinl: bool,
    /// A pure helper call was inlined (`Plan::pureinl`).
    pub(super) pureinl: bool,
    /// The increments of the loops being lowered whose overflow check cannot fire (`ovf_elide.rs`): (statement, variable).
    pub(super) ovf: Vec<(usize, usize)>,
    /// One was lowered without its check (`Plan::ovfelide`).
    pub(super) ovfelide: bool,
    /// Variables bound by an immutable `let` to a `Vec`'s length (`ovf_elide.rs::ovf_len_let`).
    pub(super) ovf_len: Vec<usize>,
    /// The entries of `ovf` whose counter's `j + 1` needs no check while active (`ovf_elide.rs::ovf_next`): (index into
    /// `ovf`, active: lowering is between the loop's condition and its increment).
    pub(super) nxt: Vec<(usize, bool)>,
    /// One was lowered without its check (`Plan::nextelide`).
    pub(super) nextelide: bool,
    /// The receiver of the last runtime `len` of a `Vec` lowered (`lower_expr.rs::method`).
    pub(super) ovf_lencall: Option<E>,
    /// The facts of row bounds check elision (`bounds_elide.rs`).
    pub(super) bnd: super::bounds_elide::Bnd,
    /// An inlined step call binds an expression argument / a mutated scalar parameter (`Plan::argexpr`, `mutparam`).
    pub(super) argexpr: bool,
    pub(super) mutparam: bool,
    /// Inside an inlined step call: its first variable (the callee's are this one and every one after it).
    pub(super) callee_first: Option<usize>,
    /// The shadow stores of the callee variables' definitions (`shadow.rs`), pruned after lowering.
    pub(super) shadow: Vec<super::shadow::Store>,
    /// Debug builds or `WJ_JIT_SHADOW_CHECK`: `Plan::shadow`, set before the exit bodies are emitted.
    pub(super) shadow_base: usize,
    pub(super) inl_failed: bool,
    /// This lowering may inline step calls (the switch is on and this is not the retry without them).
    pub(super) step_ok: bool,
}

/// A loop being lowered: where `continue` goes (the head, or a `for` loop's increment), where `break`
/// goes (`None` for the unit's own loop: an exit, so the closure engine leaves its loop), and the
/// variable types at its head (both jumps must arrive with them).
pub(super) struct LoopCtx {
    label: Option<&'static str>,
    cont: Block,
    brk: Option<Block>,
    tys: Vec<Ty>,
    /// Some jump reached `cont` (a `for` loop's increment block is emitted only then).
    cont_used: bool,
    /// The loop's body is push-only (`pushscan`): its `push` statements may be inline.
    pub(super) push_ok: bool,
    /// Inside an inlined step call: a `continue` to it is a back edge for the shadow stores (a `while` loop's; a
    /// `for` loop's increment block has them).
    shadow: Option<super::shadow::ShadowLoop>,
}

pub(crate) fn signature(ptr: CTy, call_conv: cranelift_codegen::isa::CallConv) -> cranelift_codegen::ir::Signature {
    let mut sig = cranelift_codegen::ir::Signature::new(call_conv);
    sig.params.push(AbiParam::new(ptr));
    sig.params.push(AbiParam::new(ptr));
    sig.returns.push(AbiParam::new(types::I64));
    sig
}

/// What a unit is the machine code of: a `while` / range `for` statement, or a whole function body.
#[derive(Clone, Copy)]
pub(crate) enum Root {
    Loop(S),
    Body(&'static [S]),
}

/// Lower `root` with the locals it names (`refs`: name, slot, class at entry) into `func`. A first pass lowers it as
/// always and records what each statement loop does (`LoopInfo`); when a loop with row accesses can run without any
/// view-clearing helper (docs/design/interp-soundness/hoist.md), a second pass lowers the unit again with that loop versioned (a fast
/// copy that checks the views once, a slow copy that is the first pass's code). If the second pass fails, the first
/// pass's function is kept.
pub(crate) fn lower(
    func: &mut Function,
    fctx: &mut FunctionBuilderContext,
    it: &mut Interpreter,
    root: Root,
    reg: &Reg,
    refs: &[(&'static str, usize, Class)],
    ptr: CTy,
) -> Result<Plan, String> {
    let sig = func.signature.clone();
    match lower_versioned(func, fctx, it, root, reg, refs, ptr, it.jit_inline_step) {
        // a step call that could not be inlined refused the unit: lower it again without inlining (`inline_step.rs`)
        Err(_) if it.jit_inline_step => {
            *func = Function::new();
            func.signature = sig;
            *fctx = FunctionBuilderContext::new();
            lower_versioned(func, fctx, it, root, reg, refs, ptr, false)
        }
        r => r,
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_versioned(
    func: &mut Function,
    fctx: &mut FunctionBuilderContext,
    it: &mut Interpreter,
    root: Root,
    reg: &Reg,
    refs: &[(&'static str, usize, Class)],
    ptr: CTy,
    step_ok: bool,
) -> Result<Plan, String> {
    // `hoisted`/`hoistfail` count the fast/slow copies of the versioned loops; the switch is `hoist` (all three names are accepted, so the firing gate can name the counter)
    let versioning = !(it.fast_off("hoist") || it.fast_off("hoisted") || it.fast_off("hoistfail"));
    let sig = func.signature.clone();
    let mode = if versioning { Mode::Analyze } else { Mode::Plain };
    let (plan, info, _) = lower_pass(func, fctx, it, root, reg, refs, ptr, mode, Info::new(), step_ok)?;
    // a loop with hoistable vector guards (`hoist.rs::vbind_enter`; switch `nofast-vbindhoist`) also needs pass B
    let any = super::kinds::mutant(it, "vbindany");
    let vbind = !it.fast_off("vbindhoist");
    if !versioning || !info.values().any(|l| (!l.unsafe_ && !l.rows.is_empty()) || (vbind && l.guards(any).next().is_some())) {
        return Ok(plan);
    }
    let mut f2 = Function::new();
    f2.signature = sig;
    match lower_pass(&mut f2, fctx, it, root, reg, refs, ptr, Mode::Version, info, step_ok) {
        Ok((plan2, _, false)) => {
            *func = f2;
            Ok(plan2)
        }
        _ => Ok(plan),
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_pass(
    func: &mut Function,
    fctx: &mut FunctionBuilderContext,
    it: &mut Interpreter,
    root: Root,
    reg: &Reg,
    refs: &[(&'static str, usize, Class)],
    ptr: CTy,
    mode: Mode,
    info: Info,
    step_ok: bool,
) -> Result<(Plan, Info, bool), String> {
    let it_fast_off = it.fast_off("pushinl");
    let mut b = FunctionBuilder::new(func, fctx);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    let (ctx, buf) = (b.block_params(entry)[0], b.block_params(entry)[1]);
    let mut lo = Lo {
        b,
        it,
        reg,
        ctx,
        buf,
        ptr,
        scopes: vec![Vec::new()],
        vars: Vec::new(),
        path: Vec::new(),
        exits: Vec::new(),
        stmt_exit: Vec::new(),
        pending: Vec::new(),
        sigs: HashMap::new(),
        why: None,
        loops: Vec::new(),
        stmts: Vec::new(),
        vstructs: Vec::new(),
        frames: Vec::new(),
        inlines: false,
        f32ops: false,
        f32cell: false,
        open_joins: 0,
        natives: 0,
        row_shapes: Vec::new(),
        mode,
        info,
        active: Vec::new(),
        in_row_slow: false,
        hrows: Vec::new(),
        hidx: Vec::new(),
        vcache: Vec::new(),
        vbindhoist: false,
        broken: false,
        inl_reg: None,
        inl: None,
        exit_dirty: HashMap::new(),
        stepinl: false,
        retinl: false,
        pureinl: false,
        ovf: Vec::new(),
        ovfelide: false,
        ovf_len: Vec::new(),
        nxt: Vec::new(),
        nextelide: false,
        ovf_lencall: None,
        bnd: Default::default(),
        argexpr: false,
        mutparam: false,
        callee_first: None,
        shadow: Vec::new(),
        shadow_base: 0,
        inl_failed: false,
        step_ok,
        pushfunnel: !it_fast_off && match root {
            Root::Loop(s) => super::pushscan::site(s),
            Root::Body(l) => super::pushscan::has_site(l),
        },
        unit_label: match root {
            Root::Loop(Statement::While { label, .. } | Statement::For { label, .. }) => label.as_deref(),
            _ => None,
        },
    };
    let mut live = Vec::new();
    let mut live_structs = Vec::new();
    for (name, slot, class) in refs {
        if *slot == NO_SLOT {
            continue; // a `for` unit's counter type
        }
        let bind = match class {
            Class::Scalar(t) => {
                let id = lo.new_var(*slot, *t, false);
                let x = lo.b.ins().load(types::I64, MemFlags::trusted(), buf, (id * 8) as i32);
                let x = lo.from_bits(x, *t);
                lo.def(id, x);
                live.push((id, *slot, *t));
                Bind::Var(id)
            }
            Class::Value(shape) => {
                let sid = lo.entry_struct(*slot, shape).ok_or("a struct field without a scalar type")?;
                live_structs.push(lo.struct_spill(sid));
                Bind::Struct(sid)
            }
            c => Bind::Handle(*slot, c.clone()),
        };
        lo.scopes[0].push((name, bind));
    }
    let (ok, counter) = match root {
        Root::Body(list) => (lo.unit_body(list).is_some(), None),
        Root::Loop(Statement::While { condition, body, .. }) => (lo.root_loop(body, |lo| lo.unit_loop(condition, body)).is_some(), None),
        Root::Loop(stmt @ Statement::For { pattern, body, .. }) => {
            let ty = match refs.last() {
                Some((_, _, Class::Scalar(Ty::Int(t)))) => *t,
                _ => return Err("no counter type".into()),
            };
            let c = lo.vars.len();
            (lo.root_loop(body, |lo| lo.unit_for(stmt, pattern, body, ty)).is_some(), Some(c))
        }
        _ => return Err("not a loop".into()),
    };
    if !ok {
        return Err(lo.why.unwrap_or_default());
    }
    // test-only switch `nofast-f32units` (debug builds): a unit with an f32 value is refused, as before the f32 stage
    if lo.f32ops && lo.it.fast_off("f32units") {
        return Err("f32 values are switched off".into());
    }
    // every closure-run statement costs a spill and reload of the variables in scope around it: a loop
    // that is mostly such statements runs faster in the closure engine
    let closure_run = lo.stmts.iter().filter(|r| r.call.is_none()).count();
    if closure_run > 0 && closure_run >= lo.natives {
        return Err(format!("{} of its {} statements run in the closures", closure_run, closure_run + lo.natives));
    }
    // debug builds and `WJ_JIT_SHADOW_CHECK`: the exits inside an inlined call also write the callee's values for
    // `shadow::check`
    if (cfg!(debug_assertions) || lo.it.jit_shadow_check) && lo.exits.iter().any(|e| e.callee.is_some()) {
        lo.shadow_base = lo.vars.len();
    }
    let pending = std::mem::take(&mut lo.pending);
    for &(blk, id) in &pending {
        lo.b.switch_to_block(blk);
        lo.exit_body(id);
    }
    lo.b.seal_all_blocks();
    lo.b.finalize();
    let shadow = std::mem::take(&mut lo.shadow);
    let debug = lo.it.jit_debug.then_some(if mode == Mode::Analyze { "pass A" } else { "pass B" });
    let base = lo.shadow_base;
    let nbuf = if base > 0 { 2 * base + 1 } else { lo.vars.len() };
    let plan = Plan { live, live_structs, inlines: lo.inlines, stepinl: lo.stepinl, retinl: lo.retinl, pureinl: lo.pureinl, ovfelide: lo.ovfelide, boundselide: lo.bnd.elided, nextelide: lo.nextelide, vbindhoist: lo.vbindhoist, argexpr: lo.argexpr, mutparam: lo.mutparam, f32ops: lo.f32ops, f32cell: lo.f32cell, counter, nbuf, shadow: base, exits: lo.exits, stmts: lo.stmts, row_shapes: lo.row_shapes.into_iter().map(|(_, s)| s).collect() };
    let (info, broken) = (lo.info, lo.broken);
    // mutant `dropkeptb`: pass B's prune drops the assignments' stores it keeps
    let drop_assign = mode == Mode::Version && lo.it.mutant("dropkeptb");
    super::shadow::prune(func, &shadow, &pending, &plan.exits, debug, drop_assign);
    Ok((plan, info, broken))
}

impl Lo<'_, '_> {
    /// The registry of the statements being lowered (the inlined callee's inside an inlined call).
    pub(super) fn reg(&self) -> &Reg {
        self.inl_reg.as_deref().unwrap_or(self.reg)
    }

    pub(super) fn lookup(&self, name: &str) -> Option<&Bind> {
        let base = self.frames.last().copied().unwrap_or(0);
        self.scopes[base..].iter().rev().flat_map(|s| s.iter().rev()).find(|(n, _)| *n == name).map(|(_, b)| b)
    }

    /// Bind `name` in the innermost scope.
    pub(super) fn bind(&mut self, name: &'static str, b: Bind) {
        self.scopes.last_mut().expect("scope").push((name, b));
    }

    pub(super) fn push_scope(&mut self) {
        self.scopes.push(Vec::new());
    }

    pub(super) fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    pub(super) fn scope_count(&self) -> usize {
        self.scopes.len()
    }

    pub(super) fn new_var(&mut self, slot: usize, ty: Ty, fresh: bool) -> usize {
        // a callee's slots are its frame's: kept apart from the loop's own for the hoisting analysis
        let slot = if self.inl.is_some() && slot != NO_SLOT { slot + super::inline_step::SLOTS } else { slot };
        let var = self.b.declare_var(cty(ty));
        self.vars.push(Var { var, slot, ty, fresh });
        self.vars.len() - 1
    }

    /// Define program variable `id` (pass A records the definition for the loops being lowered; inside an inlined
    /// step call, a callee variable's value is also stored to its slot: `shadow.rs`).
    pub(super) fn def(&mut self, id: usize, v: V) {
        self.def_as(id, v, false);
    }

    /// `def`; `assign`: an assignment, not a binding (mutant `dropstore`).
    fn def_as(&mut self, id: usize, v: V, assign: bool) {
        let slot = self.vars[id].slot;
        self.note_def(slot);
        self.b.def_var(self.vars[id].var, v);
        self.shadow_def(id, v, assign);
    }

    pub(super) fn tys(&self) -> Vec<Ty> {
        self.vars.iter().map(|v| v.ty).collect()
    }

    pub(super) fn set_tys(&mut self, tys: &[Ty]) {
        for (v, t) in self.vars.iter_mut().zip(tys) {
            v.ty = *t;
        }
    }

    /// Do the variables that existed at a loop head (`head`) still have their head types?
    fn same_tys(&mut self, head: &[Ty]) -> bool {
        let same = self.vars.iter().zip(head).all(|(v, t)| v.ty == *t);
        if !same {
            self.refused(|| "a local's width changes from one iteration to the next".into());
        }
        same
    }

    pub(super) fn from_bits(&mut self, x: V, t: Ty) -> V {
        match t {
            Ty::Int(_) => x,
            Ty::Flt(_) => self.b.ins().bitcast(types::F64, MemFlags::new(), x),
            Ty::Bool => self.b.ins().ireduce(types::I8, x),
        }
    }

    pub(super) fn to_bits(&mut self, x: V, t: Ty) -> V {
        match t {
            Ty::Int(_) => x,
            Ty::Flt(_) => self.b.ins().bitcast(types::I64, MemFlags::new(), x),
            Ty::Bool => self.b.ins().uextend(types::I64, x),
        }
    }

    /// The loop's own variables in scope (not those of a call being inlined), and its struct locals
    /// (their field variables are among the spills, slotless).
    fn in_scope(&self) -> (Vec<Spill>, Vec<StructSpill>) {
        let (mut spills, mut structs) = (Vec::new(), Vec::new());
        let top = self.frames.first().copied().unwrap_or(self.scopes.len());
        for scope in &self.scopes[..top] {
            for (_, bind) in scope {
                match bind {
                    Bind::Var(id) => {
                        let v = &self.vars[*id];
                        spills.push(Spill { buf: *id, slot: v.slot, ty: v.ty, fresh: v.fresh });
                    }
                    Bind::Struct(sid) => {
                        let sp = self.struct_spill(*sid);
                        for (_, b, t) in &sp.fields {
                            spills.push(Spill { buf: *b, slot: NO_SLOT, ty: *t, fresh: true });
                        }
                        structs.push(sp);
                    }
                    Bind::Handle(..) => {}
                }
            }
        }
        (spills, structs)
    }

    /// Inside an inlined step call: the callee part of an exit (`CalleeExit`). `caller` are the caller's spills (a
    /// parameter bound to a caller variable or struct is the caller's, not stored twice).
    fn callee_exit(&self, caller: &[Spill]) -> Option<Box<CalleeExit>> {
        let inl = self.inl.as_ref()?;
        let top = self.frames.first().copied().unwrap_or(self.scopes.len());
        // the callee's scopes end where a nested inlined frame's begin (mutant `inlpurepath` takes them all)
        let end = if self.it.mutant("inlpurepath") { self.scopes.len() } else { self.frames.get(1).copied().unwrap_or(self.scopes.len()) };
        let theirs = |b: usize| caller.iter().any(|sp| sp.buf == b);
        let (mut spills, mut names) = (Vec::new(), Vec::new());
        for scope in &self.scopes[top..end.max(top)] {
            for (name, bind) in scope {
                match bind {
                    Bind::Var(id) if !theirs(*id) => {
                        let v = &self.vars[*id];
                        let slot = if v.slot == NO_SLOT { NO_SLOT } else { v.slot - super::inline_step::SLOTS };
                        spills.push(Spill { buf: *id, slot, ty: v.ty, fresh: v.fresh });
                        names.push(*name);
                    }
                    Bind::Struct(sid) => {
                        let sp = self.struct_spill(*sid);
                        if sp.fields.iter().any(|(_, b, _)| theirs(*b)) {
                            continue;
                        }
                        for (_, b, t) in &sp.fields {
                            spills.push(Spill { buf: *b, slot: NO_SLOT, ty: *t, fresh: true });
                            names.push(*name);
                        }
                    }
                    _ => {}
                }
            }
        }
        // the frames nested in the callee: their variables are never the callee's
        let mut nested = Vec::new();
        if let Some(&n) = self.frames.get(1) {
            for scope in &self.scopes[n.min(self.scopes.len())..] {
                for (name, bind) in scope {
                    match bind {
                        Bind::Var(id) => nested.push((*id, *name)),
                        Bind::Struct(sid) => nested.extend(self.struct_spill(*sid).fields.iter().map(|(_, b, _)| (*b, *name))),
                        _ => {}
                    }
                }
            }
        }
        // the oracle for the parameter table: each parameter the callee declares (`inl.names`), looked up in the callee's
        // parameter scope (`scopes[top]`, where the parameters are bound first): its binding's kind, and the variable and
        // type of each cell now. `shadow::check` requires exactly one table entry per name, of the matching kind and with the
        // same cells, and an entry for no parameter is an error
        let mut scope_params = Vec::new();
        if let Some(scope) = self.scopes.get(top) {
            for name in &inl.names {
                let found = scope.iter().find(|(n, _)| n == name).filter(|_| !(self.it.mutant("inlmissingparam") && Some(name) == inl.names.first()));
                let Some((_, bind)) = found else {
                    scope_params.push(ScopeParam { name, kind: ScopeKind::Missing, cells: Vec::new() });
                    continue;
                };
                let (kind, cells) = match bind {
                    Bind::Var(id) => (ScopeKind::Var, vec![(*id, self.vars[*id].ty)]),
                    Bind::Struct(sid) => (ScopeKind::Struct, self.struct_spill(*sid).fields.iter().map(|(_, b, t)| (*b, *t)).collect()),
                    Bind::Handle(..) => (ScopeKind::Handle, Vec::new()),
                };
                scope_params.push(ScopeParam { name, kind, cells });
            }
        }
        let params = inl.params.clone();
        Some(Box::new(CalleeExit { spills, names, params, scope_params, nested }))
    }

    fn new_exit(&mut self, planned: bool) -> usize {
        let (spills, structs) = self.in_scope();
        // inside an inlined call (`inline_step.rs`) the closure engine resumes at the call statement
        let path = match &self.inl {
            Some(i) => self.path[..i.path_len].to_vec(),
            None => self.path.clone(),
        };
        let callee = self.callee_exit(&spills);
        self.exits.push(Exit { path, spills, planned, after: false, structs, poison: false, callee });
        let id = self.exits.len() - 1;
        if let Some(i) = &self.inl {
            if !self.it.mutant("inldirty") {
                self.exit_dirty.insert(id, i.dirty);
            }
        }
        id
    }

    /// Run statement `s` with its closure code: spill the variables in scope (the helper writes them
    /// to their slots), call, reload them. A statement that raised (an error, `return`, `break`...)
    /// or left a variable with another type leaves machine code after it.
    fn run_stmt(&mut self, s: S, call: Option<std::rc::Rc<crate::interpreter::resolved::osr::CallReg>>) -> Option<()> {
        if !self.frames.is_empty() {
            return None; // inside an inlined call: the whole caller statement is the unit of resumption
        }
        let (spills, structs) = self.in_scope();
        // A boxed struct `let` gets its box from the first write after the binding (an exit's or a
        // closure-run statement's); later writes in the iteration fill that box. This is exact in the
        // `let`'s own block, which is straight-line; a statement in a nested block while the box is still
        // to be made would leave the points after the block not knowing whether it was.
        let depth = self.scopes.len() - 1;
        let mut boxing = Vec::new();
        for (d, scope) in self.scopes.iter().enumerate() {
            for (_, bind) in scope {
                if let Bind::Struct(sid) = bind {
                    let s = &self.vstructs[*sid];
                    if s.fresh() && self.reg().kind(s.slot()) == Some(crate::interpreter::resolved::osr::SlotKind::Boxed) {
                        if d != depth {
                            return None;
                        }
                        boxing.push(*sid);
                    }
                }
            }
        }
        // a loop `let` that is a walker slot gets a fresh one per binding: only its own closures can
        if spills.iter().any(|sp| sp.fresh && sp.slot != NO_SLOT && self.reg().kind(sp.slot) == Some(crate::interpreter::resolved::osr::SlotKind::Boxed)) {
            return None;
        }
        for sp in &spills {
            let x = self.b.use_var(self.vars[sp.buf].var);
            let x = self.to_bits(x, sp.ty);
            self.b.ins().store(MemFlags::trusted(), x, self.buf, (sp.buf * 8) as i32);
        }
        let native = call.is_some();
        self.stmts.push(StmtRun { stmt: s, spills: spills.clone(), structs, call });
        for sid in boxing {
            self.vstructs[sid].boxed();
        }
        let k = self.b.ins().iconst(types::I64, (self.stmts.len() - 1) as i64);
        let buf = self.buf;
        // a native call clears views like any closure-run statement: `note_call` keeps a loop around it from hoisting
        let status = match native {
            true => self.call("call_unit", rt::call_unit as *const () as usize, &[buf, k], false, false),
            false => self.call("run_stmt", rt::run_stmt as *const () as usize, &[buf, k], false, false),
        };
        // after the statement: an exit that resumes at the next one
        let mut path = self.path.clone();
        path.last_mut()?.idx += 1;
        self.exits.push(Exit { path, spills: Vec::new(), planned: true, after: true, structs: Vec::new(), poison: false, callee: None });
        let id = self.exits.len() - 1;
        let (ex, cont) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(status, ex, &[], cont, &[]);
        self.pending.push((ex, id));
        self.b.switch_to_block(cont);
        self.b.seal_block(cont);
        for sp in &spills {
            let x = self.b.ins().load(types::I64, MemFlags::trusted(), self.buf, (sp.buf * 8) as i32);
            let x = self.from_bits(x, sp.ty);
            self.def(sp.buf, x);
        }
        Some(())
    }

    /// Store the variables of exit `id` and return its number (emitted after the loop is lowered). An inlined
    /// callee's variables are already in the buffer (their shadow stores, `shadow.rs`).
    pub(super) fn exit_body(&mut self, id: usize) {
        if self.shadow_base > 0 {
            self.shadow_oracle(id);
        }
        let spill = |lo: &mut Self| {
            for sp in lo.exits[id].spills.clone() {
                let x = lo.b.use_var(lo.vars[sp.buf].var);
                let x = lo.to_bits(x, sp.ty);
                lo.b.ins().store(MemFlags::trusted(), x, lo.buf, (sp.buf * 8) as i32);
            }
        };
        if let Some(dirty) = self.exit_dirty.get(&id).copied() {
            // a poisoned exit resumes nothing, but `shadow::check` compares the exit's values with the oracle's: they
            // are stored before the poison branch when the check is on
            if self.shadow_base > 0 {
                spill(self);
            }
            self.poison_if(id, dirty);
        }
        spill(self);
        let r = self.b.ins().iconst(types::I64, id as i64);
        self.b.ins().return_(&[r]);
    }

    /// Leave through the current statement's exit when `cond` holds.
    pub(super) fn bail_if(&mut self, cond: V) {
        let ex = match self.stmt_exit.last().copied().flatten() {
            Some(blk) => blk,
            None => {
                let id = self.new_exit(false);
                let blk = self.b.create_block();
                self.pending.push((blk, id));
                *self.stmt_exit.last_mut().expect("statement") = Some(blk);
                blk
            }
        };
        let cont = self.b.create_block();
        self.b.ins().brif(cond, ex, &[], cont, &[]);
        self.b.switch_to_block(cont);
        self.b.seal_block(cont);
    }

    /// The stop poll of a loop head: when the interpreter's stop flag is set (`--timeout`), leave machine code with
    /// the stop error. One load of the flag's address and one of the byte per iteration. The helper is called
    /// directly, not through `Lo::call`: the trap is no helper call of the fast copy (`note_call`).
    pub(super) fn poll_stop(&mut self) {
        let at = self.b.ins().load(types::I64, MemFlags::trusted(), self.ctx, rt::STOP);
        let set = self.b.ins().load(types::I8, MemFlags::trusted(), at, 0);
        let (trap, cont) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(set, trap, &[], cont, &[]);
        self.b.switch_to_block(trap);
        self.b.seal_block(trap);
        let sig = self.helper("stop_trap", 0, false);
        let callee = self.b.ins().iconst(self.ptr, rt::stop_trap as *const () as usize as i64);
        self.b.ins().call_indirect(sig, callee, &[self.ctx]);
        self.exit_now(false);
        self.b.switch_to_block(cont);
        self.b.seal_block(cont);
    }

    /// Leave unconditionally (`break`/`continue`/`return`/the loop's end), resuming at the current path.
    pub(super) fn exit_now(&mut self, planned: bool) {
        let id = self.new_exit(planned);
        let blk = self.b.create_block();
        self.b.ins().jump(blk, &[]);
        self.pending.push((blk, id));
    }

    /// A runtime helper's signature: `n` `i64` parameters after the context (`f`: all `f64`, no context).
    pub(super) fn helper(&mut self, name: &'static str, n: usize, float: bool) -> SigRef {
        if let Some(s) = self.sigs.get(name) {
            return *s;
        }
        let mut sig = self.b.func.signature.clone();
        sig.params.clear();
        sig.returns.clear();
        if float {
            sig.params.extend((0..n).map(|_| AbiParam::new(types::F64)));
            sig.returns.push(AbiParam::new(types::F64));
        } else {
            sig.params.push(AbiParam::new(self.ptr));
            sig.params.extend((0..n).map(|_| AbiParam::new(types::I64)));
            sig.returns.push(AbiParam::new(types::I64));
        }
        let r = self.b.import_signature(sig);
        self.sigs.insert(name, r);
        r
    }

    /// Before a helper call: `if ctx.pk != 0 { flush_push(ctx) }` (the pending push length is written into the vector so the
    /// helper sees the real one; docs/design/interp-soundness/pushlen.md, protocol 1).
    fn flush_pending_push(&mut self) {
        let pk = self.b.ins().load(types::I64, MemFlags::trusted(), self.ctx, rt::PK);
        let (flush, join) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(pk, flush, &[], join, &[]);
        self.b.switch_to_block(flush);
        self.b.seal_block(flush);
        let sig = self.helper("flush_push", 0, false);
        let callee = self.b.ins().iconst(self.ptr, rt::flush_push as *const () as usize as i64);
        self.b.ins().call_indirect(sig, callee, &[self.ctx]);
        self.b.ins().jump(join, &[]);
        self.b.switch_to_block(join);
        self.b.seal_block(join);
    }

    /// Call helper `f` (context first unless `float`), then leave if it reported failure.
    pub(super) fn call(&mut self, name: &'static str, f: usize, args: &[V], float: bool, fallible: bool) -> V {
        self.note_call(name);
        let sig = self.helper(name, args.len(), float);
        if self.pushfunnel {
            self.flush_pending_push();
        }
        let callee = self.b.ins().iconst(self.ptr, f as i64);
        let mut all = Vec::with_capacity(args.len() + 1);
        if !float {
            all.push(self.ctx);
        }
        all.extend_from_slice(args);
        let call = self.b.ins().call_indirect(sig, callee, &all);
        let r = self.b.inst_results(call)[0];
        if fallible {
            let fl = self.b.ins().load(types::I64, MemFlags::trusted(), self.ctx, rt::FAIL);
            self.bail_if(fl);
        }
        r
    }

    /// A function unit: the whole body, from its first statement to its end. The body list has no registered block
    /// scope (`leave_compiled` releases the frame), but every statement has its code and a location; the end is a
    /// planned exit that resumes after the last statement, and writes back only what outlives the call (the
    /// parameters: a `&mut` one is the caller's place), not the body's own `let`s.
    fn unit_body(&mut self, list: &'static [S]) -> Option<()> {
        let ok = list.iter().all(|s| self.reg().code(s).is_some() && loc(s).is_some());
        if !ok {
            self.refused(|| "a function body the closure engine cannot resume in (an island or no location)".into());
            return None;
        }
        self.scopes.push(Vec::new());
        let mut ended = false;
        for (i, s) in list.iter().enumerate() {
            self.path.push(Level { list, idx: i, for_: None });
            self.stmt_exit.push(None);
            let r = self.stmt(s);
            self.stmt_exit.pop();
            self.path.pop();
            if r? {
                ended = true;
                break;
            }
        }
        if !ended {
            self.path.push(Level { list, idx: list.len(), for_: None });
            let id = self.new_exit(true);
            let e = &mut self.exits[id];
            // Why dropping the `fresh` spills is sound, and why keeping the parameter ones is only defensive (the
            // survivor mutants M1/M1s clear both and no program differs): what machine code holds in registers is a
            // scalar or a struct local whose home is (a) a plain slot of this frame, which `leave_compiled` truncates
            // right after, or (b) a boxed cell created by the boxed-parameter prologue or a body `let`, which only
            // this frame names: a closure literal in the body refuses the unit (`unit_body`/`native`), and a
            // `&mut` parameter (a `Value::Ref` chain) classifies `Opaque` and is reached through helpers, never held
            // in a register. Invariant relied on: the unit never holds a caller-visible place in a register.
            e.spills.retain(|sp| !sp.fresh);
            e.structs.retain(|sp| !sp.fresh);
            let blk = self.b.create_block();
            self.b.ins().jump(blk, &[]);
            self.pending.push((blk, id));
            self.path.pop();
        }
        self.scopes.pop();
        Some(())
    }

    fn unit_loop(&mut self, cond: E, body: &'static [S]) -> Option<()> {
        self.check_block(body)?;
        let head = self.b.create_block();
        self.b.ins().jump(head, &[]);
        let entry = self.b.current_block()?;
        self.b.seal_block(entry);
        self.b.switch_to_block(head);
        let tys0 = self.tys();
        let ovf = self.ovf_enter(cond, body);
        // a failed check in the condition resumes at the head (the closure engine evaluates it)
        self.stmt_exit.push(None);
        self.poll_stop();
        let c = self.cond(cond)?;
        self.ovf_next_arm(ovf);
        let (bb, out) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(c, bb, &[], out, &[]);
        self.stmt_exit.pop();
        self.b.switch_to_block(out);
        self.b.seal_block(out);
        self.exit_now(true);
        self.b.switch_to_block(bb);
        self.b.seal_block(bb);
        let push_ok = super::pushscan::loop_ok(Some(cond), body);
        self.loops.push(LoopCtx { label: self.unit_label, cont: head, brk: None, tys: tys0.clone(), cont_used: false, push_ok, shadow: None });
        let ended = self.block(body)?;
        self.loops.pop();
        self.ovf_leave(ovf);
        if !ended {
            if !self.same_tys(&tys0) {
                return None;
            }
            self.b.ins().jump(head, &[]);
        }
        self.b.seal_block(head);
        Some(())
    }

    /// `break` / `continue` (with an optional label): a jump when the target loop is being lowered
    /// here, an exit (the closure engine runs the statement) when it is the unit's own `break`.
    fn jump_out(&mut self, label: Option<&str>, is_break: bool) -> Option<bool> {
        let k = match label {
            None => self.loops.len().checked_sub(1)?,
            Some(l) => self.loops.iter().rposition(|c| c.label == Some(l))?,
        };
        if self.inl.as_ref().is_some_and(|i| k < i.loops) {
            return None; // out of an inlined call's own loops
        }
        if is_break && self.loops[k].brk.is_none() {
            self.exit_now(true);
            return Some(true);
        }
        let tys = self.loops[k].tys.clone();
        if !self.same_tys(&tys) {
            return None;
        }
        let target = if is_break { self.loops[k].brk? } else { self.loops[k].cont };
        if !is_break {
            self.loops[k].cont_used = true;
            self.back_stores(self.loops[k].shadow);
        }
        self.b.ins().jump(target, &[]);
        Some(true)
    }

    /// Every statement of `list` can be resumed at (registered code, a location) and the block's scope is known.
    fn check_block(&mut self, list: &'static [S]) -> Option<()> {
        let ok = self.reg().block(list).is_some() && list.iter().all(|s| self.reg().code(s).is_some() && loc(s).is_some());
        if !ok {
            self.refused(|| "a block the closure engine cannot resume in (an island or no location)".into());
        }
        ok.then_some(())
    }

    /// A statement list in its own name scope; `Some(true)`: control always leaves through an exit.
    fn block(&mut self, list: &'static [S]) -> Option<bool> {
        self.check_block(list)?;
        self.statements(list)
    }

    /// The statements of `list` in their own name scope; `Some(true)`: control always leaves through an exit.
    pub(super) fn statements(&mut self, list: &'static [S]) -> Option<bool> {
        self.scopes.push(Vec::new());
        let mut ended = false;
        for (i, s) in list.iter().enumerate() {
            self.path.push(Level { list, idx: i, for_: None });
            self.stmt_exit.push(None);
            let r = self.stmt(s);
            self.stmt_exit.pop();
            self.path.pop();
            if r? {
                ended = true;
                break;
            }
        }
        self.scopes.pop();
        Some(ended)
    }

    /// One statement; `Some(true)` when control leaves through an exit.
    fn stmt(&mut self, s: S) -> Option<bool> {
        let r = self.stmt_in(s);
        if r.is_none() {
            self.refused(|| format!("{s:?}"));
        }
        if r == Some(false) && self.inl.is_some() {
            self.note_commit(s);
        }
        r
    }

    /// Note what refused the loop (the first, innermost construct).
    pub(super) fn refused(&mut self, what: impl FnOnce() -> String) {
        if self.why.is_none() && self.it.jit_debug {
            let mut w = what();
            w.truncate(300);
            self.why = Some(w);
        }
    }

    fn stmt_in(&mut self, s: S) -> Option<bool> {
        self.bnd_stmt(s);
        self.bnd_decl_stmt(s);
        self.ovf_next_stmt(s);
        let joins = self.open_joins;
        let r = self.native(s);
        self.natives += r.is_some() as usize;
        // a simple statement outside the subset runs in the closures, if nothing was left half-built
        if r.is_none() && self.open_joins == joins && !std::mem::take(&mut self.inl_failed) {
            // a `let` binds its name to the slot the closure code fills (opaque to machine code)
            let binds = match s {
                Statement::Let { pattern: Pattern::Identifier(n) | Pattern::MutBinding(n), .. } => Some(Some((n.as_str(), self.reg().let_slot(s)?))),
                Statement::Let { .. } => None,
                Statement::Assignment { .. } | Statement::Expression { .. } => Some(None),
                _ => None,
            };
            if let Some(bind) = binds {
                if let Some(c) = self.native_call(s) {
                    if self.run_stmt(s, Some(c)).is_some() {
                        self.natives += 1;
                        return Some(false);
                    }
                }
                if self.run_stmt(s, None).is_some() {
                    if let Some((n, slot)) = bind {
                        self.scopes.last_mut()?.push((n, Bind::Handle(slot, Class::Opaque)));
                    }
                    return Some(false);
                }
            }
        }
        r
    }

    /// A call statement machine code calls natively (`rt::call_unit`, step 2a of docs/design/interp-call-unit.md;
    /// `WJ_JIT_INLINE_STEP` only): the closure compiler registered its call site (`Reg::call`: a module function, not
    /// a local closure of that name), the callee can be a function unit (`compile::fn_unit_ok`), and it is not
    /// inside an inlined call. Switch `nofast-callunit` (debug builds) leaves it a closure-run statement.
    fn native_call(&self, s: S) -> Option<std::rc::Rc<crate::interpreter::resolved::osr::CallReg>> {
        if !self.it.jit_inline_step || !self.frames.is_empty() || self.inl.is_some() {
            return None;
        }
        let Statement::Expression { expr: e @ Expression::Call { .. }, .. } = s else { return None };
        let c = self.reg.call(e)?;
        if !crate::interpreter::resolved::compile::fn_unit_ok(&c.site.f) || self.it.fast_off("callunit") {
            return None;
        }
        Some(c)
    }

    fn native(&mut self, s: S) -> Option<bool> {
        if self.inl.is_some() && matches!(s, Statement::Return { .. }) {
            return self.inl_return(s); // a `return` inside an inlined call: a jump to the call's end (`inline_step.rs`)
        }
        if let Some(r) = self.ovf_increment(s) {
            return r.map(|_| false); // a loop counter's `+ 1` that cannot overflow (`ovf_elide.rs`)
        }
        if self.step_ok {
            if let Some(r) = self.step_inline(s) {
                return r;
            }
        }
        match s {
            Statement::Let { pattern: Pattern::Identifier(n) | Pattern::MutBinding(n), type_, value, else_block: None, .. } => {
                let slot = self.reg().let_slot(s)?;
                self.reg().kind(slot)?;
                if type_.is_none() && self.struct_valued(value) {
                    self.let_struct(n.as_str(), value, slot)?;
                    return Some(false);
                }
                if type_.is_some() && self.it.jit_inline_step && matches!(value, Expression::Call { .. }) {
                    return None; // refused below anyway: do not inline a pure helper call first (`inline_pure.rs`)
                }
                self.ovf_lencall = None;
                let mut v = self.expr(value)?;
                let len_call = self.ovf_lencall;
                if let Some(t) = type_ {
                    if matches!(value, Expression::Call { .. } | Expression::MethodCall { .. }) {
                        return None; // the walker hands such a value an expected type
                    }
                    v = self.coerce(v, t)?;
                }
                let v = self.stored32(v);
                let bl = self.bnd_let(s, len_call);
                let id = self.new_var(slot, v.ty, true);
                self.def(id, v.v);
                self.scopes.last_mut()?.push((n.as_str(), Bind::Var(id)));
                self.ovf_len_let(id, s, len_call);
                self.bnd_bind(id, bl);
            }
            Statement::Assignment { target, value, compound_op, .. } => self.assign(target, value, *compound_op)?,
            Statement::Match { value, arms, .. } => {
                self.map_match(value, arms, false)?;
            }
            Statement::Expression { expr, .. } => self.effect(expr)?,
            Statement::If { condition, then_block, else_block, .. } => return self.if_stmt(condition, then_block, else_block.as_deref()),
            Statement::While { condition, body, label, .. } => self.while_stmt(condition, body, label.as_deref())?,
            Statement::For { pattern, iterable: Expression::Range { start, end, inclusive, .. }, body, label, .. } => {
                self.for_stmt(s, pattern, (start, end, *inclusive), body, label.as_deref())?
            }
            Statement::Break { label, value: None, .. } => return self.jump_out(label.as_deref(), true),
            Statement::Continue { label, .. } => return self.jump_out(label.as_deref(), false),
            Statement::Break { .. } | Statement::Return { .. } => {
                self.exit_now(true);
                return Some(true);
            }
            _ => return None,
        }
        Some(false)
    }

    fn if_stmt(&mut self, cond: E, then_b: &'static [S], else_b: Option<&'static [S]>) -> Option<bool> {
        let c = self.cond(cond)?;
        let (tb, eb, join) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        self.b.ins().brif(c, tb, &[], eb, &[]);
        let tys0 = self.tys();
        self.b.switch_to_block(tb);
        self.b.seal_block(tb);
        let t_end = self.block(then_b)?;
        if !t_end {
            self.b.ins().jump(join, &[]);
        }
        let tys_t = self.tys();
        self.set_tys(&tys0);
        self.b.switch_to_block(eb);
        self.b.seal_block(eb);
        let e_end = match else_b {
            Some(list) => self.block(list)?,
            None => false,
        };
        if !e_end {
            self.b.ins().jump(join, &[]);
        }
        match (t_end, e_end) {
            (true, true) => return Some(true),
            (false, true) => self.set_tys(&tys_t),
            (false, false) if tys_t[..tys0.len()] != self.tys()[..tys0.len()] => return None,
            _ => {}
        }
        self.b.switch_to_block(join);
        self.b.seal_block(join);
        Some(false)
    }

    fn while_stmt(&mut self, cond: E, body: &'static [S], label: Option<&'static str>) -> Option<()> {
        self.loop_versioned(Some(cond), body, |lo| lo.while_once(cond, body, label))
    }

    fn while_once(&mut self, cond: E, body: &'static [S], label: Option<&'static str>) -> Option<()> {
        let head = self.b.create_block();
        self.b.ins().jump(head, &[]);
        self.b.switch_to_block(head);
        let tys0 = self.tys();
        let shadow = self.shadow_loop();
        let ovf = self.ovf_enter(cond, body);
        self.poll_stop();
        let c = self.cond(cond)?;
        self.ovf_next_arm(ovf);
        let bnd = self.bnd_enter(cond, body);
        let (bb, out) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(c, bb, &[], out, &[]);
        self.b.switch_to_block(bb);
        self.b.seal_block(bb);
        let push_ok = super::pushscan::loop_ok(Some(cond), body);
        self.loops.push(LoopCtx { label, cont: head, brk: Some(out), tys: tys0.clone(), cont_used: false, push_ok, shadow });
        let ended = self.block(body);
        self.loops.pop();
        self.ovf_leave(ovf);
        self.bnd_leave(bnd);
        if !ended? {
            if !self.same_tys(&tys0) {
                return None;
            }
            self.back_stores(shadow);
            self.b.ins().jump(head, &[]);
        }
        self.b.seal_block(head);
        self.b.switch_to_block(out);
        self.b.seal_block(out);
        self.set_tys(&tys0);
        Some(())
    }

    /// A hidden variable (a `for` counter or end), bound in the innermost scope so exits spill it.
    fn hidden(&mut self, name: &'static str, ty: Ty, v: V) -> usize {
        let id = self.new_var(NO_SLOT, ty, true);
        self.def(id, v);
        self.scopes.last_mut().expect("scope").push((name, Bind::Var(id)));
        id
    }

    /// The loop variable of an iteration (a fresh binding of the counter's value), in a new scope.
    fn loop_var(&mut self, s: S, pattern: &'static Pattern<'static>, ty: Ty, c: V) -> Option<()> {
        let info = self.reg().for_info(s)?;
        self.scopes.push(Vec::new());
        match (pattern, info.slot) {
            (Pattern::Identifier(n) | Pattern::MutBinding(n), Some(slot)) => {
                self.reg().kind(slot)?;
                let id = self.new_var(slot, ty, true);
                self.def(id, c);
                self.scopes.last_mut()?.push((n.as_str(), Bind::Var(id)));
            }
            (Pattern::Wildcard, None) => {}
            _ => return None,
        }
        Some(())
    }

    /// `c < e` (`c <= e` when inclusive) in the counter's representation.
    fn below(&mut self, c: V, e: V, ty: IntTy, inclusive: bool) -> V {
        let cc = match (unsigned_repr(ty), inclusive) {
            (false, false) => IntCC::SignedLessThan,
            (false, true) => IntCC::SignedLessThanOrEqual,
            (true, false) => IntCC::UnsignedLessThan,
            (true, true) => IntCC::UnsignedLessThanOrEqual,
        };
        self.b.ins().icmp(cc, c, e)
    }

    /// A `for` unit: the counter and end arrive in the spill buffer (after the live-ins), the
    /// exclusive end already applied; reaching the end exits at the head with the counter.
    fn unit_for(&mut self, s: S, pattern: &'static Pattern<'static>, body: &'static [S], ty: IntTy) -> Option<()> {
        self.check_block(body)?;
        let t = Ty::Int(ty);
        let (c0, e0) = (self.vars.len(), self.vars.len() + 1);
        let c0v = self.b.ins().load(types::I64, MemFlags::trusted(), self.buf, (c0 * 8) as i32);
        let e0v = self.b.ins().load(types::I64, MemFlags::trusted(), self.buf, (e0 * 8) as i32);
        let c = self.hidden("\0counter", t, c0v);
        let e = self.hidden("\0end", t, e0v);
        let head = self.b.create_block();
        self.b.ins().jump(head, &[]);
        let entry = self.b.current_block()?;
        self.b.seal_block(entry);
        self.b.switch_to_block(head);
        let tys0 = self.tys();
        self.poll_stop();
        let (cv, ev) = (self.b.use_var(self.vars[c].var), self.b.use_var(self.vars[e].var));
        let go = self.below(cv, ev, ty, false);
        let (bb, out) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(go, bb, &[], out, &[]);
        self.b.switch_to_block(out);
        self.b.seal_block(out);
        self.exit_now(true);
        self.b.switch_to_block(bb);
        self.b.seal_block(bb);
        self.loop_var(s, pattern, t, cv)?;
        let latch = self.b.create_block();
        let push_ok = super::pushscan::own_loop_ok(s);
        self.loops.push(LoopCtx { label: self.unit_label, cont: latch, brk: None, tys: tys0.clone(), cont_used: false, push_ok, shadow: None });
        let ended = self.block(body);
        let ctx = self.loops.pop()?;
        self.scopes.pop();
        if !ended? {
            if !self.same_tys(&tys0) {
                return None;
            }
            self.b.ins().jump(latch, &[]);
        }
        if !ended? || ctx.cont_used {
            self.b.switch_to_block(latch);
            self.b.seal_block(latch);
            let cv = self.b.use_var(self.vars[c].var);
            let next = self.b.ins().iadd_imm(cv, 1);
            self.def(c, next);
            self.b.ins().jump(head, &[]);
        }
        self.b.seal_block(head);
        Some(())
    }

    /// `for x in a..b` / `a..=b` inside a unit.
    fn for_stmt(&mut self, s: S, pattern: &'static Pattern<'static>, range: (E, E, bool), body: &'static [S], label: Option<&'static str>) -> Option<()> {
        self.loop_versioned(None, body, |lo| lo.for_once(s, pattern, range, body, label))
    }

    fn for_once(&mut self, s: S, pattern: &'static Pattern<'static>, (start, end, inclusive): (E, E, bool), body: &'static [S], label: Option<&'static str>) -> Option<()> {
        let (a, z) = (self.expr(start)?, self.expr(end)?);
        let (Ty::Int(ta), Ty::Int(tz)) = (a.ty, z.ty) else { return None };
        let ty = IntTy::unify(ta, tz);
        if !int_ok(ty) {
            return None;
        }
        // the range holds the bounds' values with the unified width: they must be representable
        for (v, t) in [(a, ta), (z, tz)] {
            if unsigned_repr(t) != unsigned_repr(ty) {
                let neg = self.b.ins().icmp_imm(IntCC::SignedLessThan, v.v, 0);
                self.bail_if(neg);
            }
        }
        let t = Ty::Int(ty);
        self.scopes.push(Vec::new());
        let c = self.hidden("\0counter", t, a.v);
        let e = self.hidden("\0end", t, z.v);
        self.path.last_mut()?.for_ = Some(ForState { counter: c, end: e, ty, inclusive });
        let head = self.b.create_block();
        self.b.ins().jump(head, &[]);
        self.b.switch_to_block(head);
        let tys0 = self.tys();
        let shadow = self.shadow_loop();
        self.poll_stop();
        let (cv, ev) = (self.b.use_var(self.vars[c].var), self.b.use_var(self.vars[e].var));
        let go = self.below(cv, ev, ty, inclusive);
        let (bb, out) = (self.b.create_block(), self.b.create_block());
        self.b.ins().brif(go, bb, &[], out, &[]);
        self.b.switch_to_block(bb);
        self.b.seal_block(bb);
        self.loop_var(s, pattern, t, cv)?;
        let latch = self.b.create_block();
        let push_ok = super::pushscan::own_loop_ok(s);
        // a `continue` jumps to the increment block, which has the back edge's shadow stores
        self.loops.push(LoopCtx { label, cont: latch, brk: Some(out), tys: tys0.clone(), cont_used: false, push_ok, shadow: None });
        let ended = self.block(body);
        let ctx = self.loops.pop()?;
        self.scopes.pop();
        if !ended? {
            if !self.same_tys(&tys0) {
                return None;
            }
            self.b.ins().jump(latch, &[]);
        }
        if !ended? || ctx.cont_used {
            self.b.switch_to_block(latch);
            self.b.seal_block(latch);
            let (cv, ev) = (self.b.use_var(self.vars[c].var), self.b.use_var(self.vars[e].var));
            let next = self.b.ins().iadd_imm(cv, 1);
            self.def(c, next);
            self.back_stores(shadow);
            if inclusive {
                // the last value is the end itself: stop before the counter could pass it
                let last = self.b.ins().icmp(IntCC::Equal, cv, ev);
                self.b.ins().brif(last, out, &[], head, &[]);
            } else {
                self.b.ins().jump(head, &[]);
            }
        }
        self.b.seal_block(head);
        self.b.switch_to_block(out);
        self.b.seal_block(out);
        self.set_tys(&tys0);
        self.scopes.pop();
        self.path.last_mut()?.for_ = None;
        Some(())
    }

    /// Bind a new value to scalar variable `id` (its type may change within its class).
    pub(super) fn set_var(&mut self, id: usize, v: Val) -> Option<()> {
        if cty(v.ty) != cty(self.vars[id].ty) {
            return None;
        }
        let v = self.stored32(v);
        // the type first: the shadow store converts the value by it
        self.vars[id].ty = v.ty;
        self.def_as(id, v.v, true);
        Some(())
    }
}

pub(super) fn cty(t: Ty) -> CTy {
    match t {
        Ty::Int(_) => types::I64,
        Ty::Flt(_) => types::F64,
        Ty::Bool => types::I8,
    }
}
