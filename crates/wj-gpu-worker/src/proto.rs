//! The job and result files (design §2.2): little-endian, versioned, decoded strictly. A decoder checks every length
//! against the bytes left before it allocates, rejects unknown codes and nonzero padding, and rejects trailing bytes.

use crate::caps::Caps;
use crate::kir::{Buf, BufKind, CmpOp, Data, FOp, Kernel, Op, Uni, Width};

pub const JOB_MAGIC: &[u8; 4] = b"WJGJ";
pub const RES_MAGIC: &[u8; 4] = b"WJGR";
pub const VERSION: u16 = 3;

/// What a job asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Compute = 1,
    /// A panel render (the panel slice; refused with `Unsupported` until it lands).
    Panel = 2,
    /// Keep a buffer on the device.
    Upload = 3,
    /// Free resident buffers.
    Release = 4,
    /// Read a range of a resident buffer back.
    Read = 5,
    /// Free every resident buffer of the client that sends it.
    ResetNamespace = 6,
}

/// A buffer for the worker to keep on the device under `name`, a number the client chooses. Names are the client's own:
/// no other client can reach them. An upload under a name already held replaces that buffer.
#[derive(Clone, Debug, PartialEq)]
pub struct Upload {
    pub name: u64,
    /// Inline elements (never `Data::Resident`), at least one.
    pub data: Data,
}

/// What a job asks the worker to do.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// Keep `uploads`, then run `kernel`, whose `Data::Resident` buffers name held buffers (`uploads` included). All of
    /// it is checked before anything is kept. A run that fails drops what it uploaded and the resident buffers it was
    /// to write (their contents are unknown).
    Run { uploads: Vec<Upload>, kernel: Kernel },
    /// Keep one buffer (floats at `width`).
    Upload { width: Width, upload: Upload },
    /// Free these names. The client's own are freed; a name it does not hold is answered `UnknownBuffer`.
    Release { names: Vec<u64> },
    /// Elements `lo..lo + n` of a held buffer.
    Read { name: u64, lo: u64, n: u64 },
    /// Free everything the client holds: what it sends after giving up on a job or on a device epoch, when it no longer
    /// knows which of its names the worker kept. Holding nothing is not an error.
    ResetNamespace,
}

/// A job.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    /// The client's deadline for this job, in milliseconds.
    pub deadline_ms: u32,
    pub request: Request,
}

/// The shape of the reply that answers a job (an error answers any job).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expect {
    /// `Reply::Ok` at this width with `n` lanes per written buffer.
    Run { width: Width, n: u32 },
    /// `Reply::Done`.
    Done,
    /// `Reply::Data` of `n` elements.
    Read { n: u64 },
}

impl Job {
    /// A run with nothing to upload.
    pub fn run(deadline_ms: u32, kernel: Kernel) -> Job {
        Job { deadline_ms, request: Request::Run { uploads: Vec::new(), kernel } }
    }

    pub fn expect(&self) -> Expect {
        match &self.request {
            Request::Run { kernel, .. } => Expect::Run { width: kernel.width, n: kernel.n },
            Request::Upload { .. } | Request::Release { .. } | Request::ResetNamespace => Expect::Done,
            Request::Read { n, .. } => Expect::Read { n: *n },
        }
    }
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
    /// The client holds no buffer of that name (never uploaded, released, or dropped with the device).
    UnknownBuffer = 11,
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
        Code::UnknownBuffer,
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
            Code::UnknownBuffer => "no such resident buffer",
        }
    }
    fn from(x: u16) -> Option<Code> {
        Code::ALL.into_iter().find(|c| *c as u16 == x)
    }
}

/// A result.
#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    /// A run: the written buffers' lanes `lo..lo+n` (in buffer order), and the lanes the device flagged.
    Ok { outs: Vec<Vec<f64>>, flagged: u32, flags: Vec<u32> },
    /// An upload or a release is done.
    Done,
    /// The elements a read asked for (floats at `width`; never `Data::Resident`).
    Data { width: Width, data: Data },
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

fn kind_code(k: BufKind) -> u8 {
    match k {
        BufKind::Float => 0,
        BufKind::Int => 1,
    }
}

fn kind_of(code: u8) -> Result<BufKind, Bad> {
    match code {
        0 => Ok(BufKind::Float),
        1 => Ok(BufKind::Int),
        _ => Err(Bad(Code::Malformed)),
    }
}

/// The `u8` of a resident buffer reference (inline buffers carry their kind code).
const RESIDENT: u8 = 2;

/// Inline elements as `len, elements` (a reference has none: it is written by the caller).
fn put_elems(o: &mut Vec<u8>, w: Width, data: &Data) {
    o.extend_from_slice(&(data.len() as u64).to_le_bytes());
    match data {
        Data::Float(v) => put_floats(o, w, v),
        Data::Int(v) => v.iter().for_each(|x| o.extend_from_slice(&x.to_le_bytes())),
        Data::Resident { .. } => {}
    }
}

fn put_upload(o: &mut Vec<u8>, w: Width, u: &Upload) {
    o.extend_from_slice(&u.name.to_le_bytes());
    o.push(kind_code(u.data.kind()));
    put_elems(o, w, &u.data);
}

fn put_kernel(o: &mut Vec<u8>, k: &Kernel) {
    o.extend_from_slice(&k.lo.to_le_bytes());
    o.extend_from_slice(&k.n.to_le_bytes());
    o.extend_from_slice(&(k.bufs.len() as u16).to_le_bytes());
    for b in &k.bufs {
        let resident = matches!(b.data, Data::Resident { .. });
        o.push(if resident { RESIDENT } else { kind_code(b.data.kind()) });
        o.push(b.written as u8);
        if let Data::Resident { name, kind, len } = b.data {
            o.extend_from_slice(&name.to_le_bytes());
            o.push(kind_code(kind));
            o.extend_from_slice(&len.to_le_bytes());
        } else {
            put_elems(o, k.width, &b.data);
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
}

/// The bytes of a job.
pub fn encode_job(j: &Job) -> Vec<u8> {
    let (kind, width) = match &j.request {
        Request::Run { kernel, .. } => (Kind::Compute, kernel.width),
        Request::Upload { width, .. } => (Kind::Upload, *width),
        Request::Release { .. } => (Kind::Release, Width::F32),
        Request::Read { .. } => (Kind::Read, Width::F32),
        Request::ResetNamespace => (Kind::ResetNamespace, Width::F32),
    };
    let mut o = Vec::new();
    o.extend_from_slice(JOB_MAGIC);
    o.extend_from_slice(&VERSION.to_le_bytes());
    o.push(kind as u8);
    o.push(width_code(width));
    o.extend_from_slice(&j.deadline_ms.to_le_bytes());
    match &j.request {
        Request::Run { uploads, kernel } => {
            put_kernel(&mut o, kernel);
            o.extend_from_slice(&(uploads.len() as u16).to_le_bytes());
            uploads.iter().for_each(|u| put_upload(&mut o, width, u));
        }
        Request::Upload { upload, .. } => put_upload(&mut o, width, upload),
        Request::Release { names } => {
            o.extend_from_slice(&(names.len() as u32).to_le_bytes());
            names.iter().for_each(|n| o.extend_from_slice(&n.to_le_bytes()));
        }
        Request::Read { name, lo, n } => [name, lo, n].iter().for_each(|x| o.extend_from_slice(&x.to_le_bytes())),
        Request::ResetNamespace => {}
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
        3 => Ok(Kind::Upload),
        4 => Ok(Kind::Release),
        5 => Ok(Kind::Read),
        6 => Ok(Kind::ResetNamespace),
        _ => Err(Bad(Code::Unsupported)),
    }
}

/// `len, elements` of an inline buffer, under the element cap.
fn get_elems(r: &mut Rd, w: Width, kind: BufKind, len: u64, caps: &Caps) -> Result<Data, Bad> {
    if len > caps.max_elems {
        return Err(Bad(Code::Cap));
    }
    Ok(match kind {
        BufKind::Float => Data::Float(get_floats(r, w, len)?),
        BufKind::Int => {
            let len = r.room(len, 8)?;
            Data::Int((0..len).map(|_| r.i64()).collect::<Result<_, _>>()?)
        }
    })
}

fn get_upload(r: &mut Rd, w: Width, caps: &Caps) -> Result<Upload, Bad> {
    let name = r.u64()?;
    let kind = kind_of(r.u8()?)?;
    let len = r.u64()?;
    if len == 0 {
        return Err(Bad(Code::Malformed));
    }
    Ok(Upload { name, data: get_elems(r, w, kind, len, caps)? })
}

/// Decode a job strictly, under the worker's limits.
pub fn decode_job(bytes: &[u8], caps: &Caps) -> Result<Job, Bad> {
    let job = job_kind(bytes)?;
    if job == Kind::Panel {
        return Err(Bad(Code::Unsupported));
    }
    let mut r = Rd { b: &bytes[7..] };
    let width = match r.u8()? {
        0 => Width::F32,
        1 => Width::F64,
        _ => return Err(Bad(Code::Malformed)),
    };
    let deadline_ms = r.u32()?;
    if matches!(job, Kind::Release | Kind::Read | Kind::ResetNamespace) && width != Width::F32 {
        return Err(Bad(Code::Malformed));
    }
    let request = match job {
        Kind::Compute => {
            let kernel = get_kernel(&mut r, width, caps)?;
            let n = r.u16()? as usize;
            if n > caps.max_bufs {
                return Err(Bad(Code::Cap));
            }
            let uploads = (0..n).map(|_| get_upload(&mut r, width, caps)).collect::<Result<_, _>>()?;
            Request::Run { uploads, kernel }
        }
        Kind::Upload => Request::Upload { width, upload: get_upload(&mut r, width, caps)? },
        Kind::Release => {
            let n = r.u32()? as u64;
            if n > caps.max_resident_bufs as u64 {
                return Err(Bad(Code::Cap));
            }
            let n = r.room(n, 8)?;
            Request::Release { names: (0..n).map(|_| r.u64()).collect::<Result<_, _>>()? }
        }
        Kind::Read => Request::Read { name: r.u64()?, lo: r.u64()?, n: r.u64()? },
        Kind::ResetNamespace => Request::ResetNamespace,
        Kind::Panel => return Err(Bad(Code::Unsupported)),
    };
    r.end()?;
    Ok(Job { deadline_ms, request })
}

fn get_kernel(r: &mut Rd, width: Width, caps: &Caps) -> Result<Kernel, Bad> {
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
        let data = if kind == RESIDENT {
            let name = r.u64()?;
            let kind = kind_of(r.u8()?)?;
            let len = r.u64()?;
            if len > caps.max_elems {
                return Err(Bad(Code::Cap));
            }
            Data::Resident { name, kind, len }
        } else {
            let kind = kind_of(kind)?;
            let len = r.u64()?;
            get_elems(r, width, kind, len, caps)?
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
    Ok(Kernel { width, lo, n, bufs, unis, ops })
}

/// The shape codes of a successful result.
const RAN: u8 = 0;
const DONE: u8 = 1;
const DATA: u8 = 2;

/// The bytes of a result (`w`: the kernel's width; used by `Reply::Ok` only).
pub fn encode_reply(rep: &Reply, w: Width) -> Vec<u8> {
    let mut o = Vec::new();
    o.extend_from_slice(RES_MAGIC);
    o.extend_from_slice(&VERSION.to_le_bytes());
    match rep {
        Reply::Err(c) => o.extend_from_slice(&(*c as u16).to_le_bytes()),
        Reply::Done => {
            o.extend_from_slice(&0u16.to_le_bytes());
            o.push(DONE);
        }
        Reply::Data { width, data } => {
            o.extend_from_slice(&0u16.to_le_bytes());
            o.push(DATA);
            o.push(width_code(*width));
            o.push(kind_code(data.kind()));
            put_elems(&mut o, *width, data);
        }
        Reply::Ok { outs, flagged, flags } => {
            o.extend_from_slice(&0u16.to_le_bytes());
            o.push(RAN);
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

/// Decode a result strictly (the client side). `expect`: the shape of the job it answers.
pub fn decode_reply(bytes: &[u8], expect: Expect) -> Result<Reply, Bad> {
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
    let width_of = |code: u8| match code {
        0 => Ok(Width::F32),
        1 => Ok(Width::F64),
        _ => Err(Bad(Code::Malformed)),
    };
    let (want_w, want_n) = match (r.u8()?, expect) {
        (RAN, Expect::Run { width, n }) => (width, n),
        (DONE, Expect::Done) => {
            r.end()?;
            return Ok(Reply::Done);
        }
        (DATA, Expect::Read { n }) => {
            let width = width_of(r.u8()?)?;
            let kind = kind_of(r.u8()?)?;
            if r.u64()? != n {
                return Err(Bad(Code::Malformed));
            }
            let data = match kind {
                BufKind::Float => Data::Float(get_floats(&mut r, width, n)?),
                BufKind::Int => {
                    let n = r.room(n, 8)?;
                    Data::Int((0..n).map(|_| r.i64()).collect::<Result<_, _>>()?)
                }
            };
            r.end()?;
            return Ok(Reply::Data { width, data });
        }
        _ => return Err(Bad(Code::Malformed)),
    };
    let w = width_of(r.u8()?)?;
    if w != want_w {
        return Err(Bad(Code::Malformed));
    }
    let nout = r.u16()? as usize;
    let mut outs = Vec::with_capacity(nout.min(16));
    for _ in 0..nout {
        let n = r.u32()?;
        if n != want_n {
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
        Job::run(500, kernel())
    }

    fn kernel() -> Kernel {
        Kernel {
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
        }
    }

    /// One job of each residency shape.
    fn resident_jobs() -> Vec<Job> {
        let mut k = kernel();
        k.bufs[1].data = Data::Resident { name: 7, kind: BufKind::Int, len: 8 };
        let upload = Upload { name: 7, data: Data::Int(vec![-1, 2, 3, 4, 5, 6, 7, 8]) };
        let floats = Upload { name: u64::MAX, data: Data::Float(vec![-0.0, 1.5]) };
        [
            Request::Run { uploads: vec![upload.clone()], kernel: k },
            Request::Upload { width: Width::F64, upload: floats },
            Request::Release { names: vec![0, 7, u64::MAX] },
            Request::Read { name: 7, lo: 2, n: 5 },
            Request::ResetNamespace,
        ]
        .into_iter()
        .map(|request| Job { deadline_ms: 500, request })
        .collect()
    }

    #[test]
    fn residency_jobs_round_trip_and_refuse_every_truncation() {
        for j in resident_jobs() {
            let b = encode_job(&j);
            assert_eq!(decode_job(&b, &Caps::default()), Ok(j.clone()));
            for cut in 0..b.len() {
                assert!(decode_job(&b[..cut], &Caps::default()).is_err(), "{j:?} cut at {cut} decoded");
            }
            let mut long = b;
            long.push(0);
            assert_eq!(decode_job(&long, &Caps::default()), Err(Bad(Code::Malformed)));
        }
    }

    #[test]
    fn residency_jobs_are_capped_and_empty_uploads_refused() {
        let job = |request| encode_job(&Job { deadline_ms: 1, request });
        let release = job(Request::Release { names: vec![1, 2, 3] });
        let caps = Caps { max_resident_bufs: 2, max_elems: 1, ..Caps::default() };
        assert_eq!(decode_job(&release, &caps), Err(Bad(Code::Cap)));
        let two = job(Request::Upload { width: Width::F32, upload: Upload { name: 1, data: Data::Float(vec![1.0, 2.0]) } });
        assert_eq!(decode_job(&two, &caps), Err(Bad(Code::Cap)));
        let none = job(Request::Upload { width: Width::F32, upload: Upload { name: 1, data: Data::Float(Vec::new()) } });
        assert_eq!(decode_job(&none, &Caps::default()), Err(Bad(Code::Malformed)));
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
        let ops_at = b.len() - 2 - 12 * 21; // the upload count follows the ops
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
        let run = |width, n| Expect::Run { width, n };
        let ok = Reply::Ok { outs: vec![vec![1.0, 2.0, 3.0]], flagged: 1, flags: vec![2] };
        let b = encode_reply(&ok, Width::F32);
        assert_eq!(decode_reply(&b, run(Width::F32, 3)), Ok(ok));
        assert!(decode_reply(&b, run(Width::F32, 4)).is_err(), "a result with another lane count is malformed");
        assert!(decode_reply(&b, run(Width::F64, 3)).is_err(), "a result at another width is malformed");
        assert!(decode_reply(&b, Expect::Done).is_err(), "a run's result does not answer an upload");
        let done = encode_reply(&Reply::Done, Width::F32);
        assert_eq!(decode_reply(&done, Expect::Done), Ok(Reply::Done));
        assert!(decode_reply(&done, run(Width::F32, 3)).is_err());
        for data in [Data::Float(vec![-0.0, 2.0]), Data::Int(vec![-1, 2])] {
            let got = Reply::Data { width: Width::F64, data };
            let b = encode_reply(&got, Width::F32);
            assert_eq!(decode_reply(&b, Expect::Read { n: 2 }), Ok(got));
            assert!(decode_reply(&b, Expect::Read { n: 3 }).is_err(), "a read of another length is malformed");
        }
        for c in Code::ALL {
            assert_eq!(decode_reply(&encode_reply(&Reply::Err(c), Width::F32), run(Width::F32, 3)), Ok(Reply::Err(c)));
            assert!(!c.text().is_empty());
        }
    }
}
