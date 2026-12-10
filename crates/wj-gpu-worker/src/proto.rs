//! The job and result files (design §2.2): little-endian, versioned, decoded strictly. A decoder checks every length
//! against the bytes left before it allocates, rejects unknown codes and nonzero padding, and rejects trailing bytes.

use crate::caps::Caps;
use crate::kir::{Buf, CmpOp, Data, FOp, Kernel, Op, Uni, Width};

pub const JOB_MAGIC: &[u8; 4] = b"WJGJ";
pub const RES_MAGIC: &[u8; 4] = b"WJGR";
/// 2: code 11 (`DeviceUnsupported`) added; a peer of another version is refused at connect (its status) and per file.
pub const VERSION: u16 = 2;

/// What a job asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Compute = 1,
    /// A panel render (the panel slice; refused with `Unsupported` until it lands).
    Panel = 2,
}

/// A compute job.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    /// The client's deadline for this job, in milliseconds.
    pub deadline_ms: u32,
    pub kernel: Kernel,
}

/// The error codes of a result. The text of each is fixed (T9).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    Malformed = 1,
    Version = 2,
    Unsupported = 3,
    Cap = 4,
    InvalidIr = 5,
    WidthNotAdmitted = 6,
    DeviceLost = 7,
    Timeout = 8,
    OutOfMemory = 9,
    Busy = 10,
    /// The device cannot run this kernel (a binding limit, a width its probe did not pass, a shader the driver
    /// refused): the worker logs the reason; the client's CPU runs the loop.
    DeviceUnsupported = 11,
}

impl Code {
    const ALL: [Code; 11] = [
        Code::Malformed,
        Code::Version,
        Code::Unsupported,
        Code::Cap,
        Code::InvalidIr,
        Code::WidthNotAdmitted,
        Code::DeviceLost,
        Code::Timeout,
        Code::OutOfMemory,
        Code::Busy,
        Code::DeviceUnsupported,
    ];
    pub fn text(self) -> &'static str {
        match self {
            Code::Malformed => "malformed job",
            Code::Version => "unsupported protocol version",
            Code::Unsupported => "unsupported job kind",
            Code::Cap => "over a worker limit",
            Code::InvalidIr => "invalid kernel",
            Code::WidthNotAdmitted => "the device does not admit this float width",
            Code::DeviceLost => "device lost",
            Code::Timeout => "deadline passed",
            Code::OutOfMemory => "device out of memory",
            Code::Busy => "too many jobs queued",
            Code::DeviceUnsupported => "the device cannot run this kernel (the worker logs why)",
        }
    }
    fn from(x: u16) -> Option<Code> {
        Code::ALL.into_iter().find(|c| *c as u16 == x)
    }
}

/// A result: the written buffers' lanes `lo..lo+n` (in buffer order), and the lanes the device flagged.
#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    Ok { outs: Vec<Vec<f64>>, flagged: u32, flags: Vec<u32> },
    Err(Code),
}

/// Flags listed in a result at most (the count is exact).
pub const MAX_FLAGS_LISTED: usize = 64;

struct Rd<'a> {
    b: &'a [u8],
}

#[derive(Debug, PartialEq, Eq)]
pub struct Bad(pub Code);

impl<'a> Rd<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Bad> {
        if self.b.len() < n {
            return Err(Bad(Code::Malformed));
        }
        let (h, t) = self.b.split_at(n);
        self.b = t;
        Ok(h)
    }
    fn u8(&mut self) -> Result<u8, Bad> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16, Bad> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().expect("2")))
    }
    fn u32(&mut self) -> Result<u32, Bad> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("4")))
    }
    fn u64(&mut self) -> Result<u64, Bad> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().expect("8")))
    }
    fn i64(&mut self) -> Result<i64, Bad> {
        Ok(self.u64()? as i64)
    }
    /// `n` elements of `size` bytes are left (checked before allocating).
    fn room(&self, n: u64, size: u64) -> Result<usize, Bad> {
        match n.checked_mul(size) {
            Some(b) if b <= self.b.len() as u64 => Ok(n as usize),
            _ => Err(Bad(Code::Malformed)),
        }
    }
    fn end(&self) -> Result<(), Bad> {
        if self.b.is_empty() {
            Ok(())
        } else {
            Err(Bad(Code::Malformed))
        }
    }
}

fn width_code(w: Width) -> u8 {
    match w {
        Width::F32 => 0,
        Width::F64 => 1,
    }
}

fn put_floats(out: &mut Vec<u8>, w: Width, v: &[f64]) {
    for x in v {
        match w {
            Width::F32 => out.extend_from_slice(&(*x as f32).to_bits().to_le_bytes()),
            Width::F64 => out.extend_from_slice(&x.to_bits().to_le_bytes()),
        }
    }
}

fn get_floats(r: &mut Rd, w: Width, n: u64) -> Result<Vec<f64>, Bad> {
    let size = if w == Width::F32 { 4 } else { 8 };
    let n = r.room(n, size)?;
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        v.push(match w {
            Width::F32 => f32::from_bits(r.u32()?) as f64,
            Width::F64 => f64::from_bits(r.u64()?),
        });
    }
    Ok(v)
}

/// An op as `code, a, b, c, imm` (21 bytes; unused fields zero).
fn op_fields(op: &Op) -> (u8, u32, u32, u32, u64) {
    let fop = |f: FOp| FOp::ALL.iter().position(|g| *g == f).expect("listed") as u32;
    let cmp = |c: CmpOp| CmpOp::ALL.iter().position(|d| *d == c).expect("listed") as u32;
    match *op {
        Op::Load(b, off) => (0, b, 0, 0, off as u64),
        Op::LoadInt(b, off) => (1, b, 0, 0, off as u64),
        Op::UniF(u) => (2, u, 0, 0, 0),
        Op::UniI(u) => (3, u, 0, 0, 0),
        Op::UniB(u) => (4, u, 0, 0, 0),
        Op::Len(b) => (5, b, 0, 0, 0),
        Op::ConstF(x) => (6, 0, 0, 0, x.to_bits()),
        Op::ConstI(x) => (7, 0, 0, 0, x as u64),
        Op::ConstB(x) => (8, 0, 0, 0, x as u64),
        Op::Counter(off) => (9, 0, 0, 0, off as u64),
        Op::Lane(off) => (10, 0, 0, 0, off as u64),
        Op::F(f, a, b) => (11, a, b.map_or(0, |b| b + 1), fop(f), 0),
        Op::Cmp(c, a, b) => (12, a, b, cmp(c), 0),
        Op::Not(a) => (13, a, 0, 0, 0),
        Op::And(a, b) => (14, a, b, 0, 0),
        Op::Or(a, b) => (15, a, b, 0, 0),
        Op::Select(p, a, b) => (16, p, a, b, 0),
        Op::Store(b, v) => (17, b, v, 0, 0),
    }
}

fn op_of(code: u8, a: u32, b: u32, c: u32, imm: u64) -> Result<Op, Bad> {
    let zero = |used_b: bool, used_c: bool, used_imm: bool| (used_b || b == 0) && (used_c || c == 0) && (used_imm || imm == 0);
    let bad = Err(Bad(Code::Malformed));
    let (op, ok) = match code {
        0 => (Op::Load(a, imm as i64), zero(false, false, true)),
        1 => (Op::LoadInt(a, imm as i64), zero(false, false, true)),
        2 => (Op::UniF(a), zero(false, false, false)),
        3 => (Op::UniI(a), zero(false, false, false)),
        4 => (Op::UniB(a), zero(false, false, false)),
        5 => (Op::Len(a), zero(false, false, false)),
        6 => (Op::ConstF(f64::from_bits(imm)), a == 0 && zero(false, false, true)),
        7 => (Op::ConstI(imm as i64), a == 0 && zero(false, false, true)),
        8 if imm <= 1 => (Op::ConstB(imm == 1), a == 0 && zero(false, false, true)),
        9 => (Op::Counter(imm as i64), a == 0 && zero(false, false, true)),
        10 => (Op::Lane(imm as i64), a == 0 && zero(false, false, true)),
        11 => {
            let Some(f) = FOp::ALL.get(c as usize).copied() else { return bad };
            (Op::F(f, a, b.checked_sub(1)), zero(true, true, false))
        }
        12 => {
            let Some(k) = CmpOp::ALL.get(c as usize).copied() else { return bad };
            (Op::Cmp(k, a, b), zero(true, true, false))
        }
        13 => (Op::Not(a), zero(false, false, false)),
        14 => (Op::And(a, b), zero(true, false, false)),
        15 => (Op::Or(a, b), zero(true, false, false)),
        16 => (Op::Select(a, b, c), zero(true, true, false)),
        17 => (Op::Store(a, b), zero(true, false, false)),
        _ => return bad,
    };
    if ok {
        Ok(op)
    } else {
        bad
    }
}

/// The bytes of a compute job.
pub fn encode_job(j: &Job) -> Vec<u8> {
    let k = &j.kernel;
    let mut o = Vec::new();
    o.extend_from_slice(JOB_MAGIC);
    o.extend_from_slice(&VERSION.to_le_bytes());
    o.push(Kind::Compute as u8);
    o.push(width_code(k.width));
    o.extend_from_slice(&j.deadline_ms.to_le_bytes());
    o.extend_from_slice(&k.lo.to_le_bytes());
    o.extend_from_slice(&k.n.to_le_bytes());
    o.extend_from_slice(&(k.bufs.len() as u16).to_le_bytes());
    for b in &k.bufs {
        o.push(match b.data {
            Data::Float(_) => 0,
            Data::Int(_) => 1,
        });
        o.push(b.written as u8);
        o.extend_from_slice(&(b.data.len() as u64).to_le_bytes());
        match &b.data {
            Data::Float(v) => put_floats(&mut o, k.width, v),
            Data::Int(v) => v.iter().for_each(|x| o.extend_from_slice(&x.to_le_bytes())),
        }
    }
    o.extend_from_slice(&(k.unis.len() as u16).to_le_bytes());
    for u in &k.unis {
        let (t, bits) = match *u {
            Uni::F(x) => (0u8, x.to_bits()),
            Uni::I(x) => (1, x as u64),
            Uni::B(x) => (2, x as u64),
        };
        o.push(t);
        o.extend_from_slice(&bits.to_le_bytes());
    }
    o.extend_from_slice(&(k.ops.len() as u32).to_le_bytes());
    for op in &k.ops {
        let (code, a, b, c, imm) = op_fields(op);
        o.push(code);
        o.extend_from_slice(&a.to_le_bytes());
        o.extend_from_slice(&b.to_le_bytes());
        o.extend_from_slice(&c.to_le_bytes());
        o.extend_from_slice(&imm.to_le_bytes());
    }
    o
}

/// A job's header: its kind, checked before the body is decoded.
pub fn job_kind(bytes: &[u8]) -> Result<Kind, Bad> {
    let mut r = Rd { b: bytes };
    if r.take(4)? != JOB_MAGIC {
        return Err(Bad(Code::Malformed));
    }
    if r.u16()? != VERSION {
        return Err(Bad(Code::Version));
    }
    match r.u8()? {
        1 => Ok(Kind::Compute),
        2 => Ok(Kind::Panel),
        _ => Err(Bad(Code::Unsupported)),
    }
}

/// Decode a compute job strictly, under the worker's limits.
pub fn decode_job(bytes: &[u8], caps: &Caps) -> Result<Job, Bad> {
    if job_kind(bytes)? != Kind::Compute {
        return Err(Bad(Code::Unsupported));
    }
    let mut r = Rd { b: &bytes[7..] };
    let width = match r.u8()? {
        0 => Width::F32,
        1 => Width::F64,
        _ => return Err(Bad(Code::Malformed)),
    };
    let deadline_ms = r.u32()?;
    let lo = r.i64()?;
    let n = r.u32()?;
    let nbufs = r.u16()? as usize;
    if nbufs > caps.max_bufs {
        return Err(Bad(Code::Cap));
    }
    let mut bufs = Vec::with_capacity(nbufs);
    for _ in 0..nbufs {
        let kind = r.u8()?;
        let written = match r.u8()? {
            0 => false,
            1 => true,
            _ => return Err(Bad(Code::Malformed)),
        };
        let len = r.u64()?;
        if len > caps.max_elems {
            return Err(Bad(Code::Cap));
        }
        let data = match kind {
            0 => Data::Float(get_floats(&mut r, width, len)?),
            1 => {
                let len = r.room(len, 8)?;
                Data::Int((0..len).map(|_| r.i64()).collect::<Result<_, _>>()?)
            }
            _ => return Err(Bad(Code::Malformed)),
        };
        bufs.push(Buf { data, written });
    }
    let nunis = r.u16()? as usize;
    if nunis > caps.max_unis {
        return Err(Bad(Code::Cap));
    }
    let mut unis = Vec::with_capacity(nunis);
    for _ in 0..nunis {
        let t = r.u8()?;
        let bits = r.u64()?;
        unis.push(match t {
            0 => Uni::F(f64::from_bits(bits)),
            1 => Uni::I(bits as i64),
            2 if bits <= 1 => Uni::B(bits == 1),
            _ => return Err(Bad(Code::Malformed)),
        });
    }
    let nops = r.u32()? as u64;
    if nops > caps.max_ops as u64 {
        return Err(Bad(Code::Cap));
    }
    let nops = r.room(nops, 21)?;
    let mut ops = Vec::with_capacity(nops);
    for _ in 0..nops {
        let (code, a, b, c, imm) = (r.u8()?, r.u32()?, r.u32()?, r.u32()?, r.u64()?);
        ops.push(op_of(code, a, b, c, imm)?);
    }
    r.end()?;
    Ok(Job { deadline_ms, kernel: Kernel { width, lo, n, bufs, unis, ops } })
}

/// The bytes of a result (`w`: the kernel's width; ignored for an error).
pub fn encode_reply(rep: &Reply, w: Width) -> Vec<u8> {
    let mut o = Vec::new();
    o.extend_from_slice(RES_MAGIC);
    o.extend_from_slice(&VERSION.to_le_bytes());
    match rep {
        Reply::Err(c) => o.extend_from_slice(&(*c as u16).to_le_bytes()),
        Reply::Ok { outs, flagged, flags } => {
            o.extend_from_slice(&0u16.to_le_bytes());
            o.push(width_code(w));
            o.extend_from_slice(&(outs.len() as u16).to_le_bytes());
            for v in outs {
                o.extend_from_slice(&(v.len() as u32).to_le_bytes());
                put_floats(&mut o, w, v);
            }
            o.extend_from_slice(&flagged.to_le_bytes());
            let listed = &flags[..flags.len().min(MAX_FLAGS_LISTED)];
            o.extend_from_slice(&(listed.len() as u16).to_le_bytes());
            listed.iter().for_each(|f| o.extend_from_slice(&f.to_le_bytes()));
        }
    }
    o
}

/// Decode a result strictly (the client side). `expect`: the width and the lane count of the job it answers.
pub fn decode_reply(bytes: &[u8], expect: (Width, u32)) -> Result<Reply, Bad> {
    let mut r = Rd { b: bytes };
    if r.take(4)? != RES_MAGIC || r.u16()? != VERSION {
        return Err(Bad(Code::Malformed));
    }
    let status = r.u16()?;
    if status != 0 {
        let c = Code::from(status).ok_or(Bad(Code::Malformed))?;
        r.end()?;
        return Ok(Reply::Err(c));
    }
    let w = match r.u8()? {
        0 => Width::F32,
        1 => Width::F64,
        _ => return Err(Bad(Code::Malformed)),
    };
    if w != expect.0 {
        return Err(Bad(Code::Malformed));
    }
    let nout = r.u16()? as usize;
    let mut outs = Vec::with_capacity(nout.min(16));
    for _ in 0..nout {
        let n = r.u32()?;
        if n != expect.1 {
            return Err(Bad(Code::Malformed));
        }
        outs.push(get_floats(&mut r, w, n as u64)?);
    }
    let flagged = r.u32()?;
    let listed = r.u16()? as usize;
    if listed > MAX_FLAGS_LISTED || listed > flagged as usize {
        return Err(Bad(Code::Malformed));
    }
    let flags = (0..listed).map(|_| r.u32()).collect::<Result<Vec<_>, _>>()?;
    r.end()?;
    Ok(Reply::Ok { outs, flagged, flags })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job() -> Job {
        Job {
            deadline_ms: 500,
            kernel: Kernel {
                width: Width::F32,
                lo: 3,
                n: 4,
                bufs: vec![
                    Buf { data: Data::Float(vec![1.0, 2.5, -0.0, 4.0, 5.0, 6.0, 7.0, 8.0]), written: true },
                    Buf { data: Data::Int(vec![-1, 2, 3, 4, 5, 6, 7, 8]), written: false },
                ],
                unis: vec![Uni::F(0.5), Uni::I(-7), Uni::B(true)],
                ops: vec![
                    Op::Load(0, 0),
                    Op::LoadInt(1, -1),
                    Op::UniF(0),
                    Op::F(FOp::Neg, 0, None),
                    Op::F(FOp::Add, 0, Some(2)),
                    Op::Cmp(CmpOp::Ge, 1, 1),
                    Op::Select(5, 4, 3),
                    Op::ConstF(1.5),
                    Op::Counter(-2),
                    Op::Lane(1),
                    Op::ConstB(true),
                    Op::Store(0, 6),
                ],
            },
        }
    }

    #[test]
    fn a_job_round_trips() {
        let j = job();
        assert_eq!(decode_job(&encode_job(&j), &Caps::default()), Ok(j));
    }

    #[test]
    fn every_truncation_and_trailing_byte_is_malformed() {
        let b = encode_job(&job());
        for cut in 0..b.len() {
            assert!(decode_job(&b[..cut], &Caps::default()).is_err(), "a job cut at {cut} decoded");
        }
        let mut long = b.clone();
        long.push(0);
        assert_eq!(decode_job(&long, &Caps::default()), Err(Bad(Code::Malformed)));
    }

    #[test]
    fn unknown_codes_and_padding_are_malformed() {
        let b = encode_job(&job());
        let ops_at = b.len() - 12 * 21;
        let mut x = b.clone();
        x[ops_at] = 99; // op code
        assert_eq!(decode_job(&x, &Caps::default()), Err(Bad(Code::Malformed)));
        let mut x = b.clone();
        x[ops_at + 5] = 1; // a Load's unused `b` field
        assert_eq!(decode_job(&x, &Caps::default()), Err(Bad(Code::Malformed)));
        let mut x = b.clone();
        x[4] = 9; // version
        assert_eq!(decode_job(&x, &Caps::default()), Err(Bad(Code::Version)));
        let mut x = b;
        x[6] = 2; // a panel job
        assert_eq!(decode_job(&x, &Caps::default()), Err(Bad(Code::Unsupported)));
    }

    #[test]
    fn a_huge_declared_length_is_refused_before_allocating() {
        let mut b = encode_job(&job());
        // the first buffer's length (after magic 4, version 2, kind 1, width 1, deadline 4, lo 8, n 4, nbufs 2, kind 1, written 1)
        let at = 4 + 2 + 1 + 1 + 4 + 8 + 4 + 2 + 2;
        b[at..at + 8].copy_from_slice(&(1u64 << 40).to_le_bytes());
        assert_eq!(decode_job(&b, &Caps::default()), Err(Bad(Code::Cap)));
        b[at..at + 8].copy_from_slice(&1000u64.to_le_bytes());
        assert_eq!(decode_job(&b, &Caps::default()), Err(Bad(Code::Malformed)));
    }

    #[test]
    fn results_round_trip_and_are_checked_against_the_job() {
        let ok = Reply::Ok { outs: vec![vec![1.0, 2.0, 3.0]], flagged: 1, flags: vec![2] };
        let b = encode_reply(&ok, Width::F32);
        assert_eq!(decode_reply(&b, (Width::F32, 3)), Ok(ok));
        assert!(decode_reply(&b, (Width::F32, 4)).is_err(), "a result with another lane count is malformed");
        assert!(decode_reply(&b, (Width::F64, 3)).is_err(), "a result at another width is malformed");
        for c in Code::ALL {
            assert_eq!(decode_reply(&encode_reply(&Reply::Err(c), Width::F32), (Width::F32, 3)), Ok(Reply::Err(c)));
            assert!(!c.text().is_empty());
        }
        // every code's text is its own (a device refusal never reads as "unsupported job kind")
        let mut texts: Vec<&str> = Code::ALL.iter().map(|c| c.text()).collect();
        texts.sort();
        texts.dedup();
        assert_eq!(texts.len(), Code::ALL.len());
    }
}
