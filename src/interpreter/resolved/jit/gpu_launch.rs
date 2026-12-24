//! GPU offload through the worker (design `interp-gpu-worker.md` §1 and §4; rung P2): an eligible `for` loop
//! (`offload.rs`) under `--gpu force` becomes a wire kernel (`wj_gpu_worker::kir`), goes to the worker serving the
//! spool, and comes back as the written vectors' new lanes. Nothing the device answers is trusted:
//!
//! - a kernel's first `FULL` launches run on the CPU as well and are compared lane by lane (the CPU result stands); a
//!   launch counts towards `FULL` only once its comparison has completed and agreed (a CPU unit that side-exits, a
//!   comparison that could not read the vectors: uncounted, and the kernel stays in comparison launches);
//! - after that the device's lanes are committed, and a sample of lanes is re-run through the CPU unit from the
//!   state before the launch; any difference restores that state and the CPU runs the loop;
//! - the kernel's entry guards (`Kernel::guards`) are checked before every launch; one that cannot be shown to hold
//!   for this launch (or at all) sends the lanes to the CPU;
//! - any difference, a flagged lane, or a worker error bars the kernel for the rest of the run; a missing worker
//!   or a failed transport turns the route off for the rest of the run (one `[gpu]` line under `WJ_JIT_DEBUG`).
//!
//! Vectors the device already holds are bound by name (`gpu_residency.rs`). A written vector's mirror counts as current
//! only after its launch is verified: a comparison that agreed, or a commit whose re-run lanes agreed.
//!
//! The route never changes a program's output: every path that is not a verified device result is the CPU's.

use super::offload::{self, Decision, Guard, Kernel, Op, VElem, Width};
use crate::interpreter::engine::Interpreter;
use crate::interpreter::int::IntTy;
use crate::interpreter::resolved::osr::{OsrSite, Reg, SlotKind};
use crate::interpreter::value::{FloatTy, Value};
use crate::interpreter::vecbody::{Packed, VecBody};
use crate::parser::BinaryOp;
use std::cell::Cell;
use std::rc::Rc;
use wj_gpu_worker::{kir, proto};

/// Launches of a kernel compared in full against the CPU before its lanes are committed.
const FULL: u32 = 8;
/// Committed launches re-run one lane in `SAMPLE_EVERY` through the CPU unit, and never fewer than `SAMPLE_MIN`.
const SAMPLE_EVERY: u32 = 1024;
const SAMPLE_MIN: u32 = 64;
/// A job for the worker. Its deadline is the worker's own cap on a job, so a job the worker is still working on is not
/// given up first: the client waits `client::wait_for` this long, which adds its grace.
pub(super) fn job(request: proto::Request) -> proto::Job {
    proto::Job { deadline_ms: wj_gpu_worker::caps::Caps::default().max_job_ms as u32, request }
}

/// A loop classification's offload decision and its launch record.
pub(crate) struct Site {
    pub(crate) decision: Decision,
    /// Comparison launches that completed and agreed (towards `FULL`).
    agreed: Cell<u32>,
    barred: Cell<bool>,
    /// The sample offset's generator state.
    draw: Cell<u32>,
}

impl Site {
    pub(crate) fn new(decision: Decision) -> Site {
        Site { decision, agreed: Cell::new(0), barred: Cell::new(false), draw: Cell::new(0x9e37_79b9) }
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
    Up(Box<super::gpu_residency::Link>),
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
    /// The device flagged lanes: there is nothing to compare, and what it keeps is not the host's.
    flagged: bool,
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
    let (wire, bodies) = match wire_kernel(it, b, reg, refs, k, lo, hi) {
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
    if let Err((why, kernel_wide)) = guards_hold(k, &wire) {
        if kernel_wide {
            bar(it, site, g, &format!("a guard cannot be shown to hold ({why})"));
        } else {
            say(it, site, &format!("not launched: {why}"));
        }
        return Launched::No;
    }
    let Some((outs, flagged)) = submit(it, site, g, wire, bodies) else { return Launched::No };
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
    if flagged > 0 {
        bar(it, site, g, &format!("the device flagged {flagged} lanes"));
        return Launched::Compare(Pending { site: g.clone(), gpu, flagged: true });
    }
    // test-only mutant `gpunoverify` (debug builds): trust the device: no comparison launches, no re-run lanes
    let trust = it.mutant("gpunoverify");
    // a launch counts towards `FULL` when `compare` has seen it agree, not when it is made
    if g.agreed.get() < FULL && !trust {
        say(it, site, &format!("ran on the worker ({n} lanes), compared in full with the CPU"));
        return Launched::Compare(Pending { site: g.clone(), gpu, flagged: false });
    }
    let Some(pre) = commit(it, b, &gpu) else { return Launched::No };
    let samples = if trust { Vec::new() } else { sample(g, n) };
    say(it, site, &format!("ran on the worker ({n} lanes), committed, {} lanes re-run on the CPU", samples.len()));
    Launched::Committed { pre, gpu, samples }
}

/// What a comparison found.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// Every lane of every written vector is the device's, bit for bit.
    Agree,
    /// The first lane (absolute) that differs.
    Differs(usize),
    /// A vector could not be read as the launch's lanes: not a pass.
    Unreadable,
}

fn verdict(it: &Interpreter, b: usize, p: &Pending) -> Verdict {
    for (slot, lanes) in &p.gpu.lanes {
        let found = read_vec(it, b + slot, |v| {
            let now = floats(v)?.get(p.gpu.lo..p.gpu.lo + lanes.len())?;
            Some(now.iter().zip(lanes).position(|(c, g)| c.to_bits() != g.to_bits()))
        })
        .flatten();
        match found {
            None => return Verdict::Unreadable,
            Some(Some(j)) => return Verdict::Differs(p.gpu.lo + j),
            Some(None) => {}
        }
    }
    Verdict::Agree
}

/// Compare a comparison launch's device lanes with what the CPU left (the loop ran to its end). Only an agreement
/// counts towards `FULL`; a difference, or vectors that cannot be read, bar the kernel.
pub(crate) fn compare(it: &mut Interpreter, b: usize, site: &OsrSite, p: Pending) {
    if p.flagged {
        return;
    }
    match verdict(it, b, &p) {
        Verdict::Agree => {
            p.site.agreed.set(p.site.agreed.get() + 1);
            current(it, b, &p.gpu);
        }
        Verdict::Differs(lane) => bar(it, site, &p.site, &format!("differs from the CPU at lane {lane}")),
        Verdict::Unreadable => bar(it, site, &p.site, "the comparison could not read the written vectors"),
    }
}

/// The vectors of `gpu` hold, on the host, what the device keeps for them: their mirrors are current again.
pub(crate) fn current(it: &mut Interpreter, b: usize, gpu: &Pre) {
    for (slot, _) in &gpu.lanes {
        let state = read_vec(it, b + slot, |v| match v {
            Value::Vec(body) => Some((body.body_id(), body.gen())),
            _ => None,
        });
        #[cfg(unix)]
        if let (Some(Some((id, gen))), Conn::Up(link)) = (state, &mut it.gpu) {
            link.mirrors.current(id, gen);
        }
        #[cfg(not(unix))]
        let _ = state;
    }
}

/// The kernel's entry guards for this launch (`Kernel::guards`): `Ok`, or why the lanes go to the CPU (`true`: for
/// every launch, so the kernel is barred). `Packed`, `Unique` and `Trip` are what `wire_kernel` checks, `Bounds` is
/// `kir::validate`'s, `F64` is the admitted-width check of `submit`; the rest are decided here.
fn guards_hold(k: &Kernel, wire: &kir::Kernel) -> Result<(), (&'static str, bool)> {
    for g in &k.guards {
        match g {
            Guard::Packed(_) | Guard::Bounds(..) | Guard::Unique(_) | Guard::Trip | Guard::F64 => {}
            Guard::LaneExact24 => {
                // `(i + c) as f32` is exact only while `|i + c| <= 2^24` over the launch's lanes
                let last = wire.lo as i128 + wire.n as i128 - 1;
                for op in &wire.ops {
                    if let kir::Op::Lane(c) = op {
                        if (wire.lo as i128 + *c as i128).abs() > 1 << 24 || (last + *c as i128).abs() > 1 << 24 {
                            return Err(("a lane index is past 2^24, so its f32 is not exact", false));
                        }
                    }
                }
            }
            // the worker does not report the exhaustive unary checks (design §4) yet: not shown, so not launched
            Guard::Sqrt32 => return Err(("`sqrt` needs the device's exhaustive f32 check, which the worker does not report", true)),
            Guard::Round32 => return Err(("`floor`/`ceil`/`trunc` need the device's exhaustive f32 check, which the worker does not report", true)),
        }
    }
    Ok(())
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
    match Rc::get_mut(b)?.packed_mut()? {
        Packed::Float(v, _) => Some(v),
        _ => None,
    }
}

fn slot_of(refs: &[(&'static str, usize)], name: &str) -> Option<usize> {
    refs.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)
}

/// Send the kernel over `bodies`; the written vectors' new lanes and how many lanes the device flagged, or `None` (the
/// CPU runs the loop).
#[cfg(unix)]
fn submit(it: &mut Interpreter, site: &OsrSite, g: &Site, k: kir::Kernel, bodies: Vec<Rc<VecBody>>) -> Option<(Vec<Vec<f64>>, u32)> {
    use super::gpu_residency::Gave;
    use proto::{Code, Reply};
    let width = k.width;
    let link = connect(it)?;
    if !link.client.admits(width) {
        bar(it, site, g, "the worker's device did not pass the contract probe at this width");
        return None;
    }
    let r = link.mirrors.run(&mut link.client, k, &bodies);
    if let Some(note) = link.mirrors.note(bodies.len()) {
        say(it, site, &note);
    }
    match r {
        Ok(Reply::Ok { flagged, outs, .. }) => Some((outs, flagged)),
        // a restarted worker holds nothing: not the kernel's fault
        Ok(Reply::Err(Code::UnknownBuffer)) | Err(Gave::Forgot) => {
            say(it, site, "the worker forgot a buffer: this launch runs on the CPU");
            None
        }
        Ok(Reply::Err(c)) => {
            bar(it, site, g, &format!("the worker refused it ({})", c.text()));
            None
        }
        // `decode_reply` accepts only a run's shape for a run
        Ok(Reply::Done | Reply::Data { .. }) => {
            bar(it, site, g, "the worker answered another shape");
            None
        }
        Err(Gave::Timeout) => {
            bar(it, site, g, "the worker route failed (Timeout)");
            None
        }
        Err(Gave::Inexact) => {
            bar(it, site, g, "an f32 vector holds a value that is not an f32");
            None
        }
        Err(Gave::Off(f)) => {
            it.gpu = Conn::Off;
            say(it, site, &format!("the worker route failed ({f:?}): the CPU runs every loop from now on"));
            None
        }
    }
}

/// No worker route off Unix: the CPU runs the loop.
#[cfg(not(unix))]
fn submit(it: &mut Interpreter, site: &OsrSite, g: &Site, k: kir::Kernel, bodies: Vec<Rc<VecBody>>) -> Option<(Vec<Vec<f64>>, u32)> {
    let _ = (it, site, g, k, bodies);
    None
}

/// The run's client, connecting on first use (one `[gpu]` line when there is no worker).
#[cfg(unix)]
fn connect(it: &mut Interpreter) -> Option<&mut super::gpu_residency::Link> {
    if matches!(it.gpu, Conn::Untried) {
        let root = it.gpu_spool.clone().or_else(wj_gpu_worker::client::default_root);
        it.gpu = match root.map(|r| wj_gpu_worker::client::connect(&r)) {
            Some(Ok(c)) => {
                if it.jit_debug {
                    eprintln!("[gpu] worker: device {}", c.device());
                }
                let mirrors = super::gpu_residency::Mirrors::new(&c.status);
                Conn::Up(Box::new(super::gpu_residency::Link { client: c, mirrors }))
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
        Conn::Up(link) => Some(link),
        _ => None,
    }
}

/// The wire kernel for lanes `lo..hi` and the vectors behind its buffers, when the loop's locals still have the shapes
/// the kernel was made for: packed vectors of its element types, written ones uniquely owned, scalar uniforms, a trip
/// count of `1..2^31`. Each buffer states its kind and length only; `submit` gives it a mirror's name or the elements.
#[allow(clippy::type_complexity)]
fn wire_kernel(it: &Interpreter, b: usize, reg: &Reg, refs: &[(&'static str, usize)], k: &Kernel, lo: i128, hi: i128) -> Result<(kir::Kernel, Vec<Rc<VecBody>>), &'static str> {
    let n = hi.checked_sub(lo).ok_or("the lane range overflows")?;
    if lo < 0 || n <= 0 || n >= 1 << 31 || hi > i64::MAX as i128 {
        return Err("the lane range is empty, negative or past 2^31 lanes");
    }
    let width = match k.width {
        Width::F32 => kir::Width::F32,
        Width::F64 => kir::Width::F64,
    };
    let mut bufs = Vec::with_capacity(k.vecs.len());
    let mut bodies = Vec::with_capacity(k.vecs.len());
    for v in &k.vecs {
        let slot = slot_of(refs, v.name).ok_or("a vector has no slot")?;
        let boxed = matches!(reg.kind(slot), Some(SlotKind::Boxed));
        match &it.rstack[b + slot] {
            // a walker slot: only the frame may hold it (a closure's capture would see the launch's lanes)
            Value::Ref(p) if boxed && p.path.is_empty() && p.guard.is_none() && Rc::strong_count(&p.slot) + Rc::weak_count(&p.slot) == 1 => {}
            Value::Vec(_) if !boxed => {}
            _ => return Err("a vector's slot is shared or holds no vector"),
        }
        let (data, body) = read_vec(it, b + slot, |x| {
            let Value::Vec(body) = x else { return Err("a vector slot holds no vector") };
            if v.written && Rc::strong_count(body) + Rc::weak_count(body) != 1 {
                return Err("a written vector is shared");
            }
            let kind = match (body.packed().ok_or("a vector is not packed")?, v.elem) {
                (Packed::Float(_, t), VElem::Float(w)) if same_width(*t, w) => kir::BufKind::Float,
                (Packed::Int(_, t), VElem::Int(u)) if *t == u && matches!(u, IntTy::I32 | IntTy::U32) && !v.written => kir::BufKind::Int,
                _ => return Err("a vector's elements are not the kernel's width"),
            };
            Ok((kir::Data::Resident { name: 0, kind, len: body.len() as u64 }, body.clone()))
        })
        .ok_or("a boxed vector is borrowed")??;
        bufs.push(kir::Buf { data, written: v.written });
        bodies.push(body);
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
    Ok((kir::Kernel { width, lo: lo as i64, n: n as u32, bufs, unis: unis.into_iter().map(|(_, u)| u).collect(), ops }, bodies))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interpreter::value::{FloatTy, Value};
    use crate::interpreter::vecbody::{Packed, VecBody};

    fn floats_value(v: Vec<f64>) -> Value {
        Value::Vec(Rc::new(VecBody::from_packed(Packed::Float(v, FloatTy::F64))))
    }

    fn pending(lo: usize, lanes: Vec<f64>) -> Pending {
        let site = Rc::new(Site::new(Decision::Refused(offload::Rule::E4, String::new())));
        Pending { site, gpu: Pre { lo, lanes: vec![(0, lanes)] }, flagged: false }
    }

    fn interp(v: Value) -> Interpreter {
        let mut it = Interpreter::new();
        it.rstack = vec![v];
        it
    }

    /// Mutant `resdeadlineshort` (a job asks for less than the worker's cap) turns this red.
    #[cfg(unix)]
    #[test]
    fn resident_deadline_order() {
        use wj_gpu_worker::client::{wait_for, CLIENT_GRACE_MS};
        let cap = wj_gpu_worker::caps::Caps::default().max_job_ms;
        let sent = job(proto::Request::ResetNamespace).deadline_ms;
        assert_eq!(u64::from(sent), cap, "a job's deadline is the worker's cap");
        let wait = wait_for(sent).as_millis() as u64;
        assert_eq!(wait, cap + u64::from(CLIENT_GRACE_MS));
        assert!(wait >= cap, "the client gives up before the worker does");
    }

    #[test]
    fn a_comparison_that_cannot_read_the_vectors_is_not_a_pass() {
        // the slot holds no vector
        assert_eq!(verdict(&interp(Value::Bool(true)), 0, &pending(0, vec![1.0])), Verdict::Unreadable);
        // the vector is shorter than the launch's lanes
        assert_eq!(verdict(&interp(floats_value(vec![1.0, 2.0])), 0, &pending(1, vec![2.0, 3.0])), Verdict::Unreadable);
    }

    #[test]
    fn a_comparison_agrees_only_bit_for_bit() {
        let it = interp(floats_value(vec![9.0, 1.0, 2.0, 9.0]));
        assert_eq!(verdict(&it, 0, &pending(1, vec![1.0, 2.0])), Verdict::Agree);
        assert_eq!(verdict(&it, 0, &pending(1, vec![1.0, 2.0f64.next_up()])), Verdict::Differs(2));
        // 0.0 and -0.0 are equal as numbers and different as bits
        let it = interp(floats_value(vec![0.0]));
        assert_eq!(verdict(&it, 0, &pending(0, vec![-0.0])), Verdict::Differs(0));
    }

    fn kernel(guards: Vec<Guard>) -> Kernel {
        Kernel { width: Width::F32, vecs: Vec::new(), ops: Vec::new(), guards }
    }

    fn wire(lo: i64, n: u32, c: i64) -> kir::Kernel {
        kir::Kernel { width: kir::Width::F32, lo, n, bufs: Vec::new(), unis: Vec::new(), ops: vec![kir::Op::Lane(c)] }
    }

    #[test]
    fn the_lane_guard_holds_up_to_2_pow_24_and_not_past_it() {
        let k = kernel(vec![Guard::LaneExact24]);
        assert!(guards_hold(&k, &wire(0, 1000, 0)).is_ok());
        assert!(guards_hold(&k, &wire((1 << 24) - 10, 11, 0)).is_ok(), "the last exact lane");
        assert!(guards_hold(&k, &wire((1 << 24) - 10, 12, 0)).is_err(), "one past");
        assert!(guards_hold(&k, &wire(0, 12, (1 << 24) - 10)).is_err(), "the offset counts");
        assert!(guards_hold(&k, &wire(-(1 << 24), 5, 0)).is_ok());
        assert!(guards_hold(&k, &wire(-(1 << 24) - 1, 5, 0)).is_err());
    }

    #[test]
    fn the_device_dependent_guards_are_not_shown_so_not_launched() {
        for g in [Guard::Sqrt32, Guard::Round32] {
            assert!(matches!(guards_hold(&kernel(vec![g]), &wire(0, 4, 0)), Err((_, true))));
        }
        assert!(guards_hold(&kernel(vec![Guard::Packed(0), Guard::Trip, Guard::Unique(0), Guard::Bounds(0, 0, 0), Guard::F64]), &wire(0, 4, 0)).is_ok());
    }
}
