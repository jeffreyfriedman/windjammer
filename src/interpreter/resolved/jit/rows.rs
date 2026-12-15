//! Row views: machine code reads and writes the scalar fields of a `Vec` of structs in place (`v[i].f`)
//! instead of calling `index_field_get` / `index_field_set` for every access.
//!
//! After a helper reached such a vector (`row_build`), the context keeps, per view, the address of
//! every element's field array, validated against the shape the unit was compiled for: every element
//! a struct of that type (no destructor identity) whose typed fields hold exactly the shape's types,
//! and the vector and every element uniquely owned, so a store in place is the walker's
//! copy-on-write store with nothing to copy. Machine code then checks the view's key and the bound
//! and loads or stores the field's payload at a fixed offset (an `f64`, the `f64` carrier of an `f32`, or an `i64`
//! held as `i128`). An `f32` field's cell is the walker's `Value::Float(f64, F32)`: the same payload offset and the same
//! eight bytes as an `f64` field, told apart by the type the view checked (docs/design/interp-soundness/f32-rows.md).
//!
//! A view is valid until anything could share, replace or retype an element: closure code
//! (`run_stmt`), `push`, and every helper store clear them all (`clear`). Building scans the whole
//! vector, so it is paid for by the helper calls it saves: each costs credit, each slow-path access
//! earns some (`CREDIT_*`), so a loop that keeps invalidating its views never scans more than a
//! constant factor of the helper work it already does.
//!
//! Nested rows (docs/design/interp-soundness/nested-rows.md): for `v[i].a.f`, `a` a struct field, the table also keeps
//! the address of `a`'s field array, per element, for every nested field the unit reads or writes (`RowPlan::used`).
//! The nested struct must be uniquely owned too; one shared nested struct and the vector gets no view.

use super::kinds::{cell_rounded, same_name, ty_is, Shape, Ty};
use super::rt::Ctx;
use crate::interpreter::int::IntTy;
use crate::interpreter::value::{FloatTy, Value};
use std::rc::Rc;

/// One row view (`Ctx::rows`), read by machine code.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct RowView {
    /// `row_key(slot, shape)`; 0: empty.
    pub(crate) key: i64,
    /// Elements (the table has `RowPlan::stride` entries for each).
    pub(crate) len: i64,
    /// Address of the table of element field-array addresses (`Ctx::row_tbls`).
    pub(crate) tbl: i64,
}

/// What a unit's views of one local are validated against: the element shape, and which of its nested struct fields
/// (bit `j`: `shape.nested[j]`) the unit reaches through the view. The table holds, per element, the address of its
/// field array, then one entry per nested field: the address of that struct's field array (0 when not used).
pub(crate) struct RowPlan {
    pub(crate) shape: Shape,
    pub(crate) used: u64,
}

impl RowPlan {
    /// Table entries per element.
    pub(crate) fn stride(shape: &Shape) -> i64 {
        1 + shape.nested.len() as i64
    }
}

pub(crate) const ROWS: usize = 2;
pub(crate) const CREDIT_START: i64 = 32;
pub(crate) const CREDIT_PER_MISS: i64 = 8;

/// The key of a view: the local's slot and the plan's shape index (never 0).
pub(crate) fn row_key(slot: usize, shape: usize) -> i64 {
    (((shape as i64) + 1) << 24) | (slot as i64 + 1)
}

/// Where a field's payload lives: the field array's stride, and the payload's offset inside an
/// element of it for an `f64` field (`Value::Float`) and an `i64` field (`Value::Int`, low word).
pub(crate) struct Layout {
    pub(crate) stride: i64,
    pub(crate) float: i64,
    pub(crate) int: i64,
}

pub(crate) fn layout() -> Layout {
    let f: (Rc<str>, Value) = (Rc::from(""), Value::Float(0.0, FloatTy::F64));
    let i: (Rc<str>, Value) = (Rc::from(""), Value::Int(0, IntTy::I64));
    let at = |base: &(Rc<str>, Value), p: *const u8| p as i64 - base as *const _ as i64;
    let float = match &f.1 {
        Value::Float(x, _) => at(&f, x as *const f64 as *const u8),
        _ => unreachable!("a float"),
    };
    let int = match &i.1 {
        Value::Int(x, _) => at(&i, x as *const i128 as *const u8),
        _ => unreachable!("an int"),
    };
    Layout { stride: std::mem::size_of::<(Rc<str>, Value)>() as i64, float, int }
}

/// Field types machine code accesses through a view: `f64`, `f32` (its carrier) and `i64`.
pub(crate) fn row_field(t: Ty) -> bool {
    matches!(t, Ty::Flt(FloatTy::F64 | FloatTy::F32) | Ty::Int(IntTy::I64))
}

impl Ctx {
    /// Forget every row view (their tables are kept for reuse).
    pub(crate) fn clear_rows(&mut self) {
        for r in &mut self.rows {
            r.key = 0;
        }
    }
}

/// Build the view of the local at `slot` for `shape` (the plan's `idx`-th) if it has none, the
/// vector qualifies and the credit covers the scan. Never fails the unit.
pub(crate) unsafe extern "C" fn row_build(c: *mut Ctx, slot: i64, shape: i64, idx: i64) -> i64 {
    // SAFETY: as in `rt::with_slot`; `shape` is a `RowPlan` the unit's plan keeps alive.
    let ctx = unsafe { &mut *c };
    let at = slot as usize % ROWS;
    let key = row_key(slot as usize, idx as usize);
    ctx.row_credit += CREDIT_PER_MISS;
    if ctx.rows[at].key == key || unsafe { (*ctx.it).fast_off("rowview") } {
        return 0;
    }
    let plan = unsafe { &*(shape as *const RowPlan) };
    if !plan.shape.nested.is_empty() {
        return unsafe { row_build_nested(c, slot, plan, key) };
    }
    let shape = &plan.shape;
    let mut tbl = std::mem::take(&mut ctx.row_tbls[at]);
    tbl.clear();
    let credit = ctx.row_credit;
    // test-only mutant `rowshared` (debug builds): an element someone else also holds gets a view too
    let shared_ok = super::kinds::mutant(unsafe { &*ctx.it }, "rowshared");
    // test-only mutant `f32cellfill` (debug builds): a view over an f32 cell that does not hold an f32
    let unrounded_ok = super::kinds::mutant(unsafe { &*ctx.it }, "f32cellfill");
    let built = unsafe { super::rt::with_value_mut(c, slot, |v| fill(v, shape, credit, &mut tbl, shared_ok, unrounded_ok)) };
    // SAFETY: as above (the helper call is over).
    let ctx = unsafe { &mut *c };
    if built {
        ctx.row_credit -= tbl.len() as i64;
        ctx.rows[at] = RowView { key, len: tbl.len() as i64, tbl: tbl.as_ptr() as i64 };
    }
    ctx.row_tbls[at] = tbl;
    0
}

/// The field-array address of every element of the vector `v`, or `false` when it does not qualify. An f32 field must
/// hold an f32 (`cell_rounded`): loads through the view are used as rounded operands.
fn fill(v: &mut Value, shape: &Shape, credit: i64, tbl: &mut Vec<i64>, shared_ok: bool, unrounded_ok: bool) -> bool {
    let Value::Vec(xs) = v else { return false };
    if xs.len() as i64 > credit {
        return false;
    }
    let Some(crate::interpreter::vecbody::VecBody::Values(items)) = Rc::get_mut(xs) else { return false };
    let rounding = shape.f32s && !unrounded_ok;
    for x in items.iter_mut() {
        let Value::Struct(s) = x else { return false };
        if shared_ok && Rc::get_mut(s).is_none() {
            // the mutant's view of a shared element (the checks below, without the ownership one)
            if s.uid != 0 || !same_name(&s.name, &shape.name) || s.fields.len() != shape.fields.len() || !s.fields.iter().zip(&shape.fields).all(|((n, x), (m, t))| same_name(n, m) && ty_is(x, t) && (!rounding || cell_rounded(x, t))) {
                return false;
            }
            tbl.push(s.fields.as_ptr() as i64);
            continue;
        }
        let Some(s) = Rc::get_mut(s) else { return false };
        if s.uid != 0 || !same_name(&s.name, &shape.name) || s.fields.len() != shape.fields.len() {
            return false;
        }
        // two loops: a shape without f32 fields pays nothing for the rounding requirement
        let same = if rounding {
            s.fields.iter().zip(&shape.fields).all(|((n, x), (m, t))| same_name(n, m) && ty_is(x, t) && cell_rounded(x, t))
        } else {
            s.fields.iter().zip(&shape.fields).all(|((n, x), (m, t))| same_name(n, m) && ty_is(x, t))
        };
        if !same {
            return false;
        }
        tbl.push(s.fields.as_mut_ptr() as i64);
    }
    true
}

/// `row_build` for a shape with nested structs: `RowPlan::stride` table entries per element.
unsafe fn row_build_nested(c: *mut Ctx, slot: i64, plan: &RowPlan, key: i64) -> i64 {
    // SAFETY: as in `row_build`.
    let ctx = unsafe { &mut *c };
    let at = slot as usize % ROWS;
    let mut tbl = std::mem::take(&mut ctx.row_tbls[at]);
    tbl.clear();
    let credit = ctx.row_credit;
    // test-only mutant `nestshare` (debug builds): a nested struct someone else also holds is viewed too
    let shared_ok = super::kinds::mutant(unsafe { &*ctx.it }, "nestshare");
    // test-only mutants (debug builds): `f32cellfill` as in `row_build`; `nestcellfill` leaves the requirement out of
    // `fill_nested` alone
    let unrounded_ok = super::kinds::mutant(unsafe { &*ctx.it }, "f32cellfill") || super::kinds::mutant(unsafe { &*ctx.it }, "nestcellfill");
    let built = unsafe { super::rt::with_value_mut(c, slot, |v| fill_nested(v, plan, credit, &mut tbl, shared_ok, unrounded_ok)) };
    // SAFETY: as above (the helper call is over).
    let ctx = unsafe { &mut *c };
    if built {
        let len = tbl.len() as i64 / RowPlan::stride(&plan.shape);
        ctx.row_credit -= len * (1 + plan.used.count_ones() as i64);
        ctx.rows[at] = RowView { key, len, tbl: tbl.as_ptr() as i64 };
        if plan.used != 0 {
            unsafe { (*ctx.it).fast.nestview += 1 };
        }
    }
    ctx.row_tbls[at] = tbl;
    0
}

/// `fill` for a shape with nested structs: per element, the address of its field array, then of the field array of
/// each nested struct the plan uses (0 for the others). The element conditions are `fill`'s (f32 cells rounded included); a used nested struct must
/// qualify too (`nested`).
fn fill_nested(v: &mut Value, plan: &RowPlan, credit: i64, tbl: &mut Vec<i64>, shared_ok: bool, unrounded_ok: bool) -> bool {
    let shape = &plan.shape;
    // `RowPlan::used` is a 64-bit set: a shape with more nested structs than it can name gets no view (closure-run)
    if shape.nested.len() > 64 {
        return false;
    }
    let Value::Vec(xs) = v else { return false };
    if xs.len() as i64 * (1 + plan.used.count_ones() as i64) > credit {
        return false;
    }
    let Some(crate::interpreter::vecbody::VecBody::Values(items)) = Rc::get_mut(xs) else { return false };
    for x in items.iter_mut() {
        let Value::Struct(s) = x else { return false };
        let Some(s) = Rc::get_mut(s) else { return false };
        if s.uid != 0 || !same_name(&s.name, &shape.name) || s.fields.len() != shape.fields.len() {
            return false;
        }
        // the element's own f32 cells must hold f32s, as in `fill` (loads of them are used as rounded operands; the
        // nested structs' cells are not: a nested load is not marked rounded)
        let rounding = shape.f32s && !unrounded_ok;
        if !s.fields.iter().zip(&shape.fields).all(|((n, x), (m, t))| same_name(n, m) && ty_is(x, t) && (!rounding || cell_rounded(x, t))) {
            return false;
        }
        let at = tbl.len();
        tbl.push(0);
        for (j, (fi, inner)) in shape.nested.iter().enumerate() {
            if plan.used >> j & 1 == 0 {
                tbl.push(0);
                continue;
            }
            match nested(&mut s.fields[*fi].1, inner, shared_ok) {
                Some(p) => tbl.push(p),
                None => return false,
            }
        }
        tbl[at] = s.fields.as_mut_ptr() as i64;
    }
    true
}

/// The field-array address of the nested struct `x`, when it is a uniquely owned struct of shape `inner` (no destructor
/// identity, every typed field holding exactly its type): a store in place is then the walker's copy-on-write store
/// with nothing to copy at either level.
fn nested(x: &mut Value, inner: &Shape, shared_ok: bool) -> Option<i64> {
    let Value::Struct(n) = x else { return None };
    let ok = |n: &crate::interpreter::value::StructVal| {
        n.uid == 0 && same_name(&n.name, &inner.name) && n.fields.len() == inner.fields.len() && n.fields.iter().zip(&inner.fields).all(|((a, x), (b, t))| same_name(a, b) && ty_is(x, t))
    };
    if shared_ok && Rc::get_mut(n).is_none() {
        return ok(n).then(|| n.fields.as_ptr() as i64);
    }
    let n = Rc::get_mut(n)?;
    ok(n).then_some(n.fields.as_mut_ptr() as i64)
}
