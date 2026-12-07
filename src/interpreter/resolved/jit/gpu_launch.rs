//! GPU offload through the worker (design `interp-gpu-worker.md` §1 and §4; rung P2): an eligible `for` loop
//! (`offload.rs`) under `--gpu force` becomes a wire kernel (`wj_gpu_worker::kir`), goes to the worker serving the
//! spool, and comes back as the written vectors' new lanes. Nothing the device answers is trusted:
//!
//! - a kernel's first `FULL` launches run on the CPU as well and are compared lane by lane (the CPU result stands);
//! - after that the device's lanes are committed, and a sample of lanes is re-run through the CPU unit from the
//!   state before the launch; any difference restores that state and the CPU runs the loop;
//! - any difference, a flagged lane, or a worker error bars the kernel for the rest of the run; a missing worker
//!   or a failed transport turns the route off for the rest of the run (one `[gpu]` line under `WJ_JIT_DEBUG`).
//!
//! The route never changes a program's output: every path that is not a verified device result is the CPU's.

use super::offload::{self, Decision, Kernel, Op, VElem, Width};
use crate::interpreter::engine::Interpreter;
use crate::interpreter::int::IntTy;
use crate::interpreter::resolved::osr::{OsrSite, Reg, SlotKind};
use crate::interpreter::value::{FloatTy, Value};
use crate::interpreter::vecbody::{Packed, VecBody};
use crate::parser::BinaryOp;
use std::cell::Cell;
use std::rc::Rc;
use wj_gpu_worker::kir;

/// Launches of a kernel compared in full against the CPU before its lanes are committed.
const FULL: u32 = 8;
/// Committed launches re-run one lane in `SAMPLE_EVERY` through the CPU unit, and never fewer than `SAMPLE_MIN`.
const SAMPLE_EVERY: u32 = 1024;
const SAMPLE_MIN: u32 = 64;
/// The deadline a launch asks of the worker.
const DEADLINE_MS: u32 = 5000;

/// A loop classification's offload decision and its launch record.
pub(crate) struct Site {
    pub(crate) decision: Decision,
    launches: Cell<u32>,
    barred: Cell<bool>,
    /// The sample offset's generator state.
    draw: Cell<u32>,
}

impl Site {
    pub(crate) fn new(decision: Decision) -> Site {
        Site { decision, launches: Cell::new(0), barred: Cell::new(false), draw: Cell::new(0x9e37_79b9) }
    }

    fn kernel(&self) -> Option<&Kernel> {
        match &self.decision {
            Decision::Eligible(k) if !self.barred.get() => Some(k),
            _ => None,
        }
    }
}

/// The run's connection to the worker.
#[derive(Default)]
pub(crate) enum Conn {
    #[default]
    Untried,
    /// No worker route for the rest of the run.
    Off,
    #[cfg(unix)]
    Up(Box<wj_gpu_worker::client::Client>),
}

/// The written vectors' lanes before a launch (`lo..lo + n` of each written vector, by slot).
pub(crate) struct Pre {
    lo: usize,
    lanes: Vec<(usize, Vec<f64>)>,
}

/// What `launch` did.
pub(crate) enum Launched {
    /// Nothing: the CPU runs the loop as always.
    No,
    /// A comparison launch: the device's lanes, compared after the CPU ran the loop (`compare`).
    Compare(Pending),
    /// The device's lanes are committed; `verify` re-runs `samples` through the CPU unit.
    Committed { pre: Pre, gpu: Pre, samples: Vec<usize> },
}

/// A comparison launch's device lanes.
pub(crate) struct Pending {
    site: Rc<Site>,
    gpu: Pre,
}

fn say(it: &Interpreter, site: &OsrSite, what: &str) {
    if it.jit_debug {
        eprintln!("[gpu] loop {} {what}", offload::at(site));
    }
}

/// Bar the kernel (and say why).
fn bar(it: &Interpreter, site: &OsrSite, g: &Site, why: &str) {
    g.barred.set(true);
    say(it, site, &format!("{why}: the CPU runs it from now on"));
}

/// Launch `g`'s kernel over lanes `lo..hi` of the loop at `site` (frame base `b`, locals `refs`), when the route is
/// on, the kernel is not barred and its guards hold now.
pub(crate) fn launch(it: &mut Interpreter, b: usize, site: &OsrSite, reg: &Reg, refs: &[(&'static str, usize)], g: &Rc<Site>, lo: i128, hi: i128) -> Launched {
    let Some(k) = g.kernel() else { return Launched::No };
    let wire = match wire_kernel(it, b, reg, refs, k, lo, hi) {
        Ok(w) => w,
        Err(why) => {
            say(it, site, &format!("not launched: {why}"));
            return Launched::No;
        }
    };
    if let Err(e) = kir::validate(&wire, &wj_gpu_worker::caps::Caps::default()) {
        // out-of-range reads for these bounds are this launch's; anything else is the kernel's
        if !matches!(e, kir::Invalid::Bounds(_)) {
            bar(it, site, g, &format!("the kernel does not convert ({})", e.text()));
        }
        return Launched::No;
    }
    let Some(outs) = submit(it, site, g, wire) else { return Launched::No };
    let slots: Vec<usize> = k.vecs.iter().filter(|v| v.written).map(|v| slot_of(refs, v.name)).collect::<Option<_>>().unwrap_or_default();
    if slots.len() != outs.len() {
        bar(it, site, g, "the worker answered another shape");
        return Launched::No;
    }
    let (lo, n) = (lo as usize, (hi - lo) as usize);
    let gpu = Pre { lo, lanes: slots.iter().copied().zip(outs).collect() };
    if gpu.lanes.iter().any(|(_, v)| v.len() != n) {
        bar(it, site, g, "the worker answered another shape");
        return Launched::No;
    }
    let count = g.launches.get() + 1;
    g.launches.set(count);
    // test-only mutant `gpunoverify` (debug builds): trust the device: no comparison launches, no re-run lanes
    let trust = it.mutant("gpunoverify");
    if count <= FULL && !trust {
        say(it, site, &format!("ran on the worker ({n} lanes), compared in full with the CPU"));
        return Launched::Compare(Pending { site: g.clone(), gpu });
    }
    let Some(pre) = commit(it, b, &gpu) else { return Launched::No };
    let samples = if trust { Vec::new() } else { sample(g, n) };
    say(it, site, &format!("ran on the worker ({n} lanes), committed, {} lanes re-run on the CPU", samples.len()));
    Launched::Committed { pre, gpu, samples }
}

/// Compare a comparison launch's device lanes with what the CPU left (the loop ran to its end).
pub(crate) fn compare(it: &mut Interpreter, b: usize, site: &OsrSite, p: Pending) {
    for (slot, lanes) in &p.gpu.lanes {
        let differs = read_vec(it, b + slot, |v| {
            let now = floats(v)?;
            now[p.gpu.lo..p.gpu.lo + lanes.len()].iter().zip(lanes).position(|(c, g)| c.to_bits() != g.to_bits())
        });
        if let Some(Some(j)) = differs {
            bar(it, site, &p.site, &format!("differs from the CPU at lane {}", p.gpu.lo + j));
            return;
        }
    }
}

/// The lanes of a committed launch to re-run: one in `SAMPLE_EVERY`, at least `SAMPLE_MIN` (all of a small launch), at
/// an offset that changes per launch.
fn sample(g: &Site, n: usize) -> Vec<usize> {
    let want = ((n as u64).div_ceil(SAMPLE_EVERY as u64).max(SAMPLE_MIN as u64) as usize).min(n);
    let stride = n / want.max(1);
    let x = g.draw.get();
    let x = x ^ (x << 13);
    let x = x ^ (x >> 17);
    let x = x ^ (x << 5);
    g.draw.set(x);
    let off = x as usize % stride.max(1);
    (0..want).map(|s| off + s * stride).filter(|&j| j < n).collect()
}

/// The lane's value in every written vector, restored to `pre` (before a re-run of lane `j`).
pub(crate) fn restore_lane(it: &mut Interpreter, b: usize, pre: &Pre, j: usize) -> Option<()> {
    for (slot, lanes) in &pre.lanes {
        edit_vec(it, b + slot, |v| floats_mut(v).map(|v| v[pre.lo + j] = lanes[j])).flatten()?;
    }
    Some(())
}

/// After the CPU re-ran lane `j`: do the written vectors hold the device's values there?
pub(crate) fn lane_agrees(it: &Interpreter, b: usize, gpu: &Pre, j: usize) -> bool {
    gpu.lanes.iter().all(|(slot, lanes)| read_vec(it, b + slot, |v| floats(v).is_some_and(|v| v[gpu.lo + j].to_bits() == lanes[j].to_bits())).unwrap_or(false))
}

/// Put every written vector back as it was before the launch.
pub(crate) fn restore_all(it: &mut Interpreter, b: usize, pre: &Pre) {
    for (slot, lanes) in &pre.lanes {
        edit_vec(it, b + slot, |v| floats_mut(v).map(|v| v[pre.lo..pre.lo + lanes.len()].copy_from_slice(lanes)));
    }
}

/// After a failed re-run: bar the kernel.
pub(crate) fn refuse(it: &Interpreter, site: &OsrSite, g: &Site, j: usize) {
    bar(it, site, g, &format!("a re-run lane ({j}) differs from the device"));
}

/// Write the device's lanes into the written vectors; returns the lanes they replaced. `None`: a vector is no longer
/// uniquely owned (nothing written).
fn commit(it: &mut Interpreter, b: usize, gpu: &Pre) -> Option<Pre> {
    let mut pre = Vec::with_capacity(gpu.lanes.len());
    for (slot, lanes) in &gpu.lanes {
        let was = edit_vec(it, b + slot, |v| floats_mut(v).map(|v| v[gpu.lo..gpu.lo + lanes.len()].to_vec())).flatten()?;
        pre.push((*slot, was));
    }
    for (slot, lanes) in &gpu.lanes {
        edit_vec(it, b + slot, |v| floats_mut(v).map(|v| v[gpu.lo..gpu.lo + lanes.len()].copy_from_slice(lanes))).flatten().expect("checked above");
    }
    Some(Pre { lo: gpu.lo, lanes: pre })
}

/// Run `f` on the vector in frame slot `at`: the slot itself, or the walker slot a boxed local holds (`wire_kernel`
/// admitted only a box nothing else holds, with an empty path).
fn read_vec<R>(it: &Interpreter, at: usize, f: impl FnOnce(&Value) -> R) -> Option<R> {
    match &it.rstack[at] {
        Value::Ref(p) => Some(f(&*p.slot.try_borrow().ok()?)),
        v => Some(f(v)),
    }
}

/// `read_vec` with write access.
fn edit_vec<R>(it: &mut Interpreter, at: usize, f: impl FnOnce(&mut Value) -> R) -> Option<R> {
    match &mut it.rstack[at] {
        Value::Ref(p) => Some(f(&mut *p.slot.try_borrow_mut().ok()?)),
        v => Some(f(v)),
    }
}

/// A packed float vector's elements.
fn floats(v: &Value) -> Option<&[f64]> {
    match v {
        Value::Vec(b) => match b.packed()? {
            Packed::Float(v, _) => Some(v),
            _ => None,
        },
        _ => None,
    }
}

/// A uniquely owned packed float vector's elements, its unpacked cache dropped.
fn floats_mut(v: &mut Value) -> Option<&mut Vec<f64>> {
    let Value::Vec(b) = v else { return None };
    match Rc::get_mut(b)? {
        VecBody::Packed(Packed::Float(v, _), cache) => {
            cache.take();
            Some(v)
        }
        _ => None,
    }
}

fn slot_of(refs: &[(&'static str, usize)], name: &str) -> Option<usize> {
    refs.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)
}

/// Send the kernel; the written vectors' new lanes, or `None` (the CPU runs the loop).
fn submit(it: &mut Interpreter, site: &OsrSite, g: &Site, k: kir::Kernel) -> Option<Vec<Vec<f64>>> {
    #[cfg(unix)]
    {
        use wj_gpu_worker::proto::{Job, Reply};
        let width = k.width;
        let client = connect(it)?;
        if !client.admits(width) {
            bar(it, site, g, "the worker's device did not pass the contract probe at this width");
            return None;
        }
        let r = client.submit(&Job { deadline_ms: DEADLINE_MS, kernel: k });
        match r {
            Ok(Reply::Ok { flagged: 0, outs, .. }) => Some(outs),
            Ok(Reply::Ok { flagged, .. }) => {
                bar(it, site, g, &format!("the device flagged {flagged} lanes"));
                None
            }
            Ok(Reply::Err(c)) => {
                bar(it, site, g, &format!("the worker refused it ({})", c.text()));
                None
            }
            Err(f) => {
                it.gpu = Conn::Off;
                say(it, site, &format!("the worker route failed ({f:?}): the CPU runs every loop from now on"));
                None
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (it, site, g, k);
        None
    }
}

/// The run's client, connecting on first use (one `[gpu]` line when there is no worker).
#[cfg(unix)]
fn connect(it: &mut Interpreter) -> Option<&mut wj_gpu_worker::client::Client> {
    if matches!(it.gpu, Conn::Untried) {
        let root = it.gpu_spool.clone().or_else(wj_gpu_worker::client::default_root);
        it.gpu = match root.map(|r| wj_gpu_worker::client::connect(&r)) {
            Some(Ok(c)) => {
                if it.jit_debug {
                    eprintln!("[gpu] worker: device {}", c.device());
                }
                Conn::Up(Box::new(c))
            }
            Some(Err(a)) => {
                if it.jit_debug {
                    eprintln!("[gpu] worker: {}: the CPU runs every loop", a.text());
                }
                Conn::Off
            }
            None => Conn::Off,
        };
    }
    match &mut it.gpu {
        Conn::Up(c) => Some(c),
        _ => None,
    }
}

/// The wire kernel for lanes `lo..hi`, when the loop's locals still have the shapes the kernel was made for: packed
/// vectors of its element types, written ones uniquely owned, scalar uniforms, a trip count of `1..2^31`.
fn wire_kernel(it: &Interpreter, b: usize, reg: &Reg, refs: &[(&'static str, usize)], k: &Kernel, lo: i128, hi: i128) -> Result<kir::Kernel, &'static str> {
    let n = hi.checked_sub(lo).ok_or("the lane range overflows")?;
    if lo < 0 || n <= 0 || n >= 1 << 31 || hi > i64::MAX as i128 {
        return Err("the lane range is empty, negative or past 2^31 lanes");
    }
    let width = match k.width {
        Width::F32 => kir::Width::F32,
        Width::F64 => kir::Width::F64,
    };
    let mut bufs = Vec::with_capacity(k.vecs.len());
    for v in &k.vecs {
        let slot = slot_of(refs, v.name).ok_or("a vector has no slot")?;
        let boxed = matches!(reg.kind(slot), Some(SlotKind::Boxed));
        match &it.rstack[b + slot] {
            // a walker slot: only the frame may hold it (a closure's capture would see the launch's lanes)
            Value::Ref(p) if boxed && p.path.is_empty() && p.guard.is_none() && Rc::strong_count(&p.slot) + Rc::weak_count(&p.slot) == 1 => {}
            Value::Vec(_) if !boxed => {}
            _ => return Err("a vector's slot is shared or holds no vector"),
        }
        let data = read_vec(it, b + slot, |x| {
            let Value::Vec(body) = x else { return Err("a vector slot holds no vector") };
            if v.written && Rc::strong_count(body) + Rc::weak_count(body) != 1 {
                return Err("a written vector is shared");
            }
            Ok(match (body.packed().ok_or("a vector is not packed")?, v.elem) {
                (Packed::Float(x, t), VElem::Float(w)) if same_width(*t, w) => kir::Data::Float(x.clone()),
                (Packed::Int(x, t), VElem::Int(u)) if *t == u && matches!(u, IntTy::I32 | IntTy::U32) && !v.written => kir::Data::Int(x.clone()),
                _ => return Err("a vector's elements are not the kernel's width"),
            })
        })
        .ok_or("a boxed vector is borrowed")??;
        bufs.push(kir::Buf { data, written: v.written });
    }
    let mut unis: Vec<(&'static str, kir::Uni)> = Vec::new();
    let mut ops = Vec::with_capacity(k.ops.len());
    for op in &k.ops {
        ops.push(match *op {
            Op::Load(v, off) => kir::Op::Load(v as u32, off),
            Op::LoadInt(v, off) => kir::Op::LoadInt(v as u32, off),
            Op::Uniform(name) | Op::UniformInt(name) | Op::UniformBool(name) => {
                let u = uniform(it, b, reg, refs, name, &mut unis).ok_or("a uniform is not a plain number or bool")?;
                match op {
                    Op::Uniform(_) => kir::Op::UniF(u),
                    Op::UniformInt(_) => kir::Op::UniI(u),
                    _ => kir::Op::UniB(u),
                }
            }
            Op::Len(v) => kir::Op::Len(v as u32),
            Op::Const(x) => kir::Op::ConstF(x),
            Op::IntConst(x) => kir::Op::ConstI(i64::try_from(x).map_err(|_| "an integer constant is past 64 bits")?),
            Op::BoolConst(x) => kir::Op::ConstB(x),
            Op::Counter(c) => kir::Op::Counter(c),
            Op::Lane(c) => kir::Op::Lane(c),
            Op::F(f, a, b) => kir::Op::F(fop(f), a as u32, b.map(|b| b as u32)),
            Op::Cmp(c, a, b) => kir::Op::Cmp(cmp(c).ok_or("a comparison the worker has no op for")?, a as u32, b as u32),
            Op::Not(a) => kir::Op::Not(a as u32),
            Op::And(a, b) => kir::Op::And(a as u32, b as u32),
            Op::Or(a, b) => kir::Op::Or(a as u32, b as u32),
            Op::Select(p, a, b) => kir::Op::Select(p as u32, a as u32, b as u32),
            Op::Store(v, r) => kir::Op::Store(v as u32, r as u32),
        });
    }
    Ok(kir::Kernel { width, lo: lo as i64, n: n as u32, bufs, unis: unis.into_iter().map(|(_, u)| u).collect(), ops })
}

/// Does a packed vector of `t` hold the kernel's width? (`float` vectors pack as `Lit`, which runs as f64.)
fn same_width(t: FloatTy, w: Width) -> bool {
    matches!((t, w), (FloatTy::F32, Width::F32) | (FloatTy::F64 | FloatTy::Lit, Width::F64))
}

/// The index of uniform `name` (read from its slot on first use).
fn uniform(it: &Interpreter, b: usize, reg: &Reg, refs: &[(&'static str, usize)], name: &'static str, unis: &mut Vec<(&'static str, kir::Uni)>) -> Option<u32> {
    if let Some(i) = unis.iter().position(|(n, _)| *n == name) {
        return Some(i as u32);
    }
    let slot = slot_of(refs, name)?;
    let u = match super::osr::read(it, b + slot, reg.kind(slot))? {
        Value::Float(x, _) => kir::Uni::F(x),
        Value::Int(x, _) => kir::Uni::I(i64::try_from(x).ok()?),
        Value::Bool(x) => kir::Uni::B(x),
        _ => return None,
    };
    unis.push((name, u));
    Some(unis.len() as u32 - 1)
}

fn fop(f: offload::FOp) -> kir::FOp {
    use offload::FOp as O;
    match f {
        O::Add => kir::FOp::Add,
        O::Sub => kir::FOp::Sub,
        O::Mul => kir::FOp::Mul,
        O::Div => kir::FOp::Div,
        O::Neg => kir::FOp::Neg,
        O::Abs => kir::FOp::Abs,
        O::Sqrt => kir::FOp::Sqrt,
        O::Floor => kir::FOp::Floor,
        O::Ceil => kir::FOp::Ceil,
        O::Trunc => kir::FOp::Trunc,
        O::Round => kir::FOp::Round,
        O::Min => kir::FOp::Min,
        O::Max => kir::FOp::Max,
        O::Copysign => kir::FOp::Copysign,
    }
}

fn cmp(c: BinaryOp) -> Option<kir::CmpOp> {
    Some(match c {
        BinaryOp::Lt => kir::CmpOp::Lt,
        BinaryOp::Le => kir::CmpOp::Le,
        BinaryOp::Gt => kir::CmpOp::Gt,
        BinaryOp::Ge => kir::CmpOp::Ge,
        BinaryOp::Eq => kir::CmpOp::Eq,
        BinaryOp::Ne => kir::CmpOp::Ne,
        _ => return None,
    })
}
