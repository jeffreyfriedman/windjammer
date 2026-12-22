//! A validated kernel lowered to a WGSL compute shader whose every lane either computes exactly what `kir::eval_lane`
//! computes, bit for bit, or flags itself (the CPU then computes the launch). Pure text and word packing: it builds
//! and is tested on every OS; `gpu` runs it.
//!
//! The exactness rules (design §4, the precise contract):
//!
//! - every float value is checked (`chk`): an infinity, a NaN or a subnormal flags the lane, so a device's handling of
//!   those never matters;
//! - a zero result that IEEE arithmetic could only give by underflow (a product of non-zeros, a sum that does not
//!   cancel exactly) flags, so a device that flushes is caught at the lane, not trusted;
//! - `+ - *` are the device's own (WGSL requires them correctly rounded; the contract probe checks it, contraction
//!   into an FMA included); `/` and `sqrt` start from the device's estimate and are corrected to the correctly
//!   rounded answer by the exact-product algorithms of `exact` (mirrored there step for step), or flag;
//! - `floor ceil trunc round neg abs copysign` are bit operations; `min max` are compares and flag zeros of different
//!   sign (Rust leaves that case open);
//! - integers are `vec2<u32>` (lo, hi), the IR's only integer arithmetic being the lane counter;
//! - float constants travel as bit patterns, never as decimal literals.
//!
//! Bindings (group 0): `params` (header, buffer table, uniforms), `inp` (every buffer the kernel does not write, whole),
//! `outb` (each written buffer's lanes, initialized with its input) and `flags` (one word per lane).

use crate::device::Output;
use crate::kir::{CmpOp, Data, FOp, Kernel, Op, Ty, Uni, Width};
use std::fmt::Write as _;

/// Lanes per workgroup.
pub const WG: u32 = 64;
/// The most workgroups one dispatch dimension may have: WebGPU's default `maxComputeWorkgroupsPerDimension` (65535),
/// which every conforming adapter offers. Launches past it are tiled over y, never refused.
pub const MAX_GROUPS_PER_DIM: u32 = 65535;
/// Header words of `params`: lo (2), n, the row stride of a 2D dispatch.
const HDR: usize = 4;

/// A kernel ready to launch: the shader and its four bindings' words.
#[derive(Clone, Debug)]
pub struct Lowered {
    pub wgsl: String,
    pub params: Vec<u32>,
    pub inp: Vec<u32>,
    pub out: Vec<u32>,
    /// Workgroups in x and y.
    pub groups: [u32; 2],
    /// Each written buffer's base word in `out`, in buffer order.
    pub written: Vec<usize>,
}

fn words(w: Width) -> usize {
    match w {
        Width::F32 => 1,
        Width::F64 => 2,
    }
}

fn push_f(v: &mut Vec<u32>, w: Width, x: f64) {
    match w {
        Width::F32 => v.push((x as f32).to_bits()),
        Width::F64 => {
            let b = x.to_bits();
            v.extend([b as u32, (b >> 32) as u32]);
        }
    }
}

fn push_i(v: &mut Vec<u32>, x: i64) {
    v.extend([x as u32, (x as u64 >> 32) as u32]);
}

/// The dispatch for `n` lanes: workgroups in x and y, each within `MAX_GROUPS_PER_DIM`, together covering every lane
/// (`gx * WG` is the row stride the shader's lane index uses). Even `u32::MAX` lanes (67 108 864 groups) fit.
pub fn tile(n: u32) -> (u32, u32) {
    let total = n.div_ceil(WG);
    if total <= MAX_GROUPS_PER_DIM { (total, 1) } else { (MAX_GROUPS_PER_DIM, total.div_ceil(MAX_GROUPS_PER_DIM)) }
}

/// Pack and lower a kernel `kir::validate` accepted (`tys` is its answer). `None`: too big for 32-bit word indices.
pub fn lower(k: &Kernel, tys: &[Ty]) -> Option<Lowered> {
    let w = k.width;
    let mut params = Vec::with_capacity(HDR + 4 * k.bufs.len() + 2 * k.unis.len());
    push_i(&mut params, k.lo);
    let (gx, gy) = tile(k.n);
    params.extend([k.n, gx * WG]);
    let (mut inp, mut out, mut written) = (Vec::new(), Vec::new(), Vec::new());
    let (lo, n) = (k.lo as usize, k.n as usize);
    for b in &k.bufs {
        let base = if b.written { out.len() } else { inp.len() };
        if base > u32::MAX as usize {
            return None;
        }
        params.push(base as u32);
        push_i(&mut params, b.data.len() as i64);
        params.push(0);
        match (&b.data, b.written) {
            (Data::Float(v), true) => {
                written.push(base);
                for x in &v[lo..lo + n] {
                    push_f(&mut out, w, *x);
                }
            }
            (Data::Float(v), false) => v.iter().for_each(|x| push_f(&mut inp, w, *x)),
            (Data::Int(v), _) => v.iter().for_each(|x| push_i(&mut inp, *x)),
        }
    }
    for u in &k.unis {
        match *u {
            Uni::F(x) => {
                push_f(&mut params, w, x);
                if w == Width::F32 {
                    params.push(0);
                }
            }
            Uni::I(x) => push_i(&mut params, x),
            Uni::B(x) => params.extend([x as u32, 0]),
        }
    }
    if inp.is_empty() {
        inp.push(0); // a binding is never empty
    }
    if inp.len() > u32::MAX as usize / 2 || out.len() > u32::MAX as usize / 2 {
        return None;
    }
    Some(Lowered { wgsl: shader(k, tys), params, inp, out, groups: [gx, gy], written })
}

/// The written buffers' lanes and the flagged lanes, from the words a launch left in `out` and `flags`.
pub fn unpack(k: &Kernel, l: &Lowered, out: &[u32], flags: &[u32]) -> Output {
    let w = k.width;
    let outs = l
        .written
        .iter()
        .map(|&base| {
            (0..k.n as usize)
                .map(|i| match w {
                    Width::F32 => f32::from_bits(out[base + i]) as f64,
                    Width::F64 => {
                        let at = base + 2 * i;
                        f64::from_bits(out[at] as u64 | (out[at + 1] as u64) << 32)
                    }
                })
                .collect()
        })
        .collect();
    let flags = flags.iter().take(k.n as usize).enumerate().filter(|(_, f)| **f != 0).map(|(i, _)| i as u32).collect();
    Output { outs, flags }
}

/// The width's spellings in WGSL.
struct Sp {
    f: &'static str,
    u: &'static str,
    /// Literal suffixes.
    fs: &'static str,
    us: &'static str,
    mant: u32,
    expm: u64,
    bias: i32,
    split: &'static str,
}

fn sp(w: Width) -> Sp {
    match w {
        Width::F32 => Sp { f: "f32", u: "u32", fs: "f", us: "u", mant: 23, expm: 0xff, bias: 127, split: "4097.0" },
        Width::F64 => Sp { f: "f64", u: "u64", fs: "lf", us: "lu", mant: 52, expm: 0x7ff, bias: 1023, split: "134217729.0" },
    }
}

/// A float constant of the kernel's width, from its bits.
fn fconst(w: Width, x: f64) -> String {
    match w {
        Width::F32 => format!("bitcast<f32>({:#x}u)", (x as f32).to_bits()),
        Width::F64 => format!("bitcast<f64>({:#x}lu)", x.to_bits()),
    }
}

/// The helpers: the checks, the bit operations, and the exact division and root of `exact` (same steps, same order).
fn prelude(w: Width) -> String {
    let s = sp(w);
    let (f, u, fs, us, mant, expm, bias) = (s.f, s.u, s.fs, s.us, s.mant, s.expm, s.bias);
    let sign = format!("{:#x}{us}", 1u64 << (mant + if w == Width::F32 { 8 } else { 11 }));
    let mmask = format!("{:#x}{us}", (1u64 << mant) - 1);
    let (dlo, dhi) = match w {
        Width::F32 => (fconst(w, crate::exact::f32x::DIV_LO as f64), fconst(w, crate::exact::f32x::DIV_HI as f64)),
        Width::F64 => (fconst(w, crate::exact::f64x::DIV_LO), fconst(w, crate::exact::f64x::DIV_HI)),
    };
    let (slo, shi) = (fconst(w, crate::exact::f32x::SQRT_LO as f64), fconst(w, crate::exact::f32x::SQRT_HI as f64));
    let split = s.split;
    let mut t = format!(
        r#"var<private> bad: bool;

fn fb(x: {f}) -> {u} {{ return bitcast<{u}>(x); }}
fn bf(x: {u}) -> {f} {{ return bitcast<{f}>(x); }}
fn ex(x: {f}) -> i32 {{ return i32(u32((fb(x) >> {mant}u) & {expm:#x}{us})) - {bias}; }}

// an infinity, a NaN or a subnormal flags the lane
fn chk(x: {f}) -> {f} {{
    let b = fb(x);
    let e = (b >> {mant}u) & {expm:#x}{us};
    if (e == {expm:#x}{us} || (e == 0{us} && (b & {mmask}) != 0{us})) {{ bad = true; }}
    return x;
}}
fn fadd(a: {f}, b: {f}) -> {f} {{ let r = a + b; if (r == 0.0{fs} && a != -b) {{ bad = true; }} return chk(r); }}
fn fsub(a: {f}, b: {f}) -> {f} {{ let r = a - b; if (r == 0.0{fs} && a != b) {{ bad = true; }} return chk(r); }}
fn fmul(a: {f}, b: {f}) -> {f} {{ let r = a * b; if (r == 0.0{fs} && a != 0.0{fs} && b != 0.0{fs}) {{ bad = true; }} return chk(r); }}
fn fneg(a: {f}) -> {f} {{ return bf(fb(a) ^ {sign}); }}
fn fabs(a: {f}) -> {f} {{ return bf(fb(a) & ~{sign}); }}
fn fcopysign(a: {f}, b: {f}) -> {f} {{ return bf((fb(a) & ~{sign}) | (fb(b) & {sign})); }}
fn fmin(a: {f}, b: {f}) -> {f} {{ if (a == b && fb(a) != fb(b)) {{ bad = true; }} return select(b, a, a < b); }}
fn fmax(a: {f}, b: {f}) -> {f} {{ if (a == b && fb(a) != fb(b)) {{ bad = true; }} return select(b, a, a > b); }}
fn ftrunc(a: {f}) -> {f} {{
    let e = ex(a);
    if (e < 0) {{ return bf(fb(a) & {sign}); }}
    if (e >= {mant}) {{ return a; }}
    return bf(fb(a) & ~((1{us} << u32({mant} - e)) - 1{us}));
}}
fn ffloor(a: {f}) -> {f} {{ let t = ftrunc(a); if (a < t) {{ return t - 1.0{fs}; }} return t; }}
fn fceil(a: {f}) -> {f} {{ let t = ftrunc(a); if (a > t) {{ return t + 1.0{fs}; }} return t; }}
fn fround(a: {f}) -> {f} {{ let t = ftrunc(a); let d = a - t; if (fabs(d) >= 0.5{fs}) {{ return t + fcopysign(1.0{fs}, a); }} return t; }}

fn nxt(x: {f}) -> {f} {{ return bf(fb(x) + 1{us}); }}
fn prv(x: {f}) -> {f} {{ return bf(fb(x) - 1{us}); }}
fn split(x: {f}) -> vec2<{f}> {{
    let t = {split}{fs} * x;
    let s = t - x;
    let hi = t - s;
    return vec2<{f}>(hi, x - hi);
}}
// x * y == p + e exactly
fn tprod(x: {f}, y: {f}) -> vec2<{f}> {{
    let p = x * y;
    let a = split(x);
    let b = split(y);
    let h = a.x * b.x;
    let e1 = h - p;
    let m1 = a.x * b.y;
    let e2 = e1 + m1;
    let m2 = a.y * b.x;
    let e3 = e2 + m2;
    let m3 = a.y * b.y;
    return vec2<{f}>(p, e3 + m3);
}}
fn inr(x: {f}) -> bool {{ return x >= {dlo} && x <= {dhi}; }}
fn fix_div(x: {f}, y: {f}, q0: {f}) -> {f} {{
    var q = q0;
    if (!(inr(x) && inr(y) && inr(q))) {{ bad = true; return q; }}
    for (var it = 0u; it < 4u; it++) {{
        let pr = tprod(q, y);
        let d = x - pr.x;
        let r = d - pr.y;
        let qu = nxt(q);
        let qd = prv(q);
        let hu = (qu - q) * y * 0.5{fs};
        let hd = (q - qd) * y * 0.5{fs};
        if (r < hu && r > -hd) {{ return q; }}
        if (r == hu || r == -hd) {{ bad = true; return q; }}
        if (r > 0.0{fs}) {{ q = qu; }} else {{ q = qd; }}
        if (!inr(q)) {{ bad = true; return q; }}
    }}
    bad = true;
    return q;
}}
fn fix_sqrt(a: {f}, c0: {f}) -> {f} {{
    var c = c0;
    for (var it = 0u; it < 4u; it++) {{
        let cu = nxt(c);
        let cd = prv(c);
        let l = tprod(c, cd);
        let h = tprod(c, cu);
        let above = a - l.x > l.y;
        let below = a - h.x <= h.y;
        if (above && below) {{ return c; }}
        if (!below) {{ c = cu; }} else {{ c = cd; }}
    }}
    bad = true;
    return c;
}}
"#
    );
    match w {
        Width::F32 => t.push_str(&format!(
            r#"fn fdiv(a: f32, b: f32) -> f32 {{
    if (b == 0.0f) {{ bad = true; return a; }}
    let s = (fb(a) ^ fb(b)) & {sign};
    if (a == 0.0f) {{ return bf(s); }}
    let x = fabs(a);
    let y = fabs(b);
    return bf(fb(fix_div(x, y, x / y)) | s);
}}
fn fsqrt(a: f32) -> f32 {{
    if (a == 0.0f) {{ return a; }}
    if (!(a >= {slo} && a <= {shi})) {{ bad = true; return a; }}
    return fix_sqrt(a, sqrt(a));
}}
"#
        )),
        Width::F64 => t.push_str(&format!(
            r#"fn pow2(e: i32) -> f64 {{ return bf(u64(u32(1023 + e)) << 52u); }}
fn fdiv(a: f64, b: f64) -> f64 {{
    if (b == 0.0lf) {{ bad = true; return a; }}
    let s = (fb(a) ^ fb(b)) & {sign};
    if (a == 0.0lf) {{ return bf(s); }}
    let x = fabs(a);
    let y = fabs(b);
    if (!(y >= {dlo} && y <= {dhi})) {{ bad = true; return a; }}
    let e = ex(y);
    let m = bf((fb(y) & {mmask}) | (1023lu << 52u));
    var r = f64(1.0f / f32(m));
    r = r * (2.0lf - m * r);
    r = r * (2.0lf - m * r);
    let q = (x * r) * pow2(-e);
    return bf(fb(fix_div(x, y, q)) | s);
}}
fn fsqrt(a: f64) -> f64 {{
    if (a == 0.0lf) {{ return a; }}
    if (a < 0.0lf || ex(a) == -1023) {{ bad = true; return a; }}
    let k = ex(a) >> 1u;
    let sc = pow2(-k);
    let m = (a * sc) * sc;
    var y = f64(1.0f / sqrt(f32(m)));
    y = y * (1.5lf - 0.5lf * m * y * y);
    y = y * (1.5lf - 0.5lf * m * y * y);
    return fix_sqrt(m, m * y) * pow2(k);
}}
"#
        )),
    }
    t.push_str(
        r#"fn add64(a: vec2<u32>, b: vec2<u32>) -> vec2<u32> {
    let l = a.x + b.x;
    return vec2<u32>(l, a.y + b.y + select(0u, 1u, l < a.x));
}
fn ilt(a: vec2<u32>, b: vec2<u32>) -> bool {
    let x = bitcast<i32>(a.y);
    let y = bitcast<i32>(b.y);
    return x < y || (x == y && a.x < b.x);
}
fn ieq(a: vec2<u32>, b: vec2<u32>) -> bool { return a.x == b.x && a.y == b.y; }
// a lane counter as an i32, when it is one
fn small(v: vec2<u32>) -> bool { return v.y == select(0u, 0xffffffffu, (v.x & 0x80000000u) != 0u); }

@group(0) @binding(1) var<storage, read> inp: array<u32>;
@group(0) @binding(2) var<storage, read_write> outb: array<u32>;
@group(0) @binding(3) var<storage, read_write> flags: array<u32>;
"#,
    );
    t
}

fn cmp_text(c: CmpOp) -> &'static str {
    match c {
        CmpOp::Lt => "<",
        CmpOp::Le => "<=",
        CmpOp::Gt => ">",
        CmpOp::Ge => ">=",
        CmpOp::Eq => "==",
        CmpOp::Ne => "!=",
    }
}

/// Words in `params` for a kernel: header, a four-word row per buffer, two words per uniform.
fn params_words(k: &Kernel) -> usize {
    HDR + 4 * k.bufs.len() + 2 * k.unis.len()
}

/// `params` words padded to whole `vec4<u32>`s (a uniform array has a 16-byte stride). The padding is zero.
pub fn uniform_words(params: &[u32]) -> Vec<u32> {
    let mut v = params.to_vec();
    v.resize(params.len().div_ceil(4) * 4, 0);
    v
}

/// Bytes of the uniform buffer that holds `params_words` words.
pub fn uniform_bytes(params_words: usize) -> u64 {
    params_words.div_ceil(4) as u64 * 16
}

/// The `params` binding and its one word accessor `P(i)`: the only place the word index is split into a vec4 index
/// and a lane. `params` is a uniform (not a storage buffer) so a kernel binds three storage buffers, which every
/// adapter with the WebGPU baseline of four-or-fewer can take (lavapipe on Mesa 21 reports 3).
fn params_decl(words: usize) -> String {
    let n = words.div_ceil(4);
    format!("@group(0) @binding(0) var<uniform> params: array<vec4<u32>, {n}>;\nfn P(i: u32) -> u32 {{ return params[i / 4u][i % 4u]; }}\n")
}

/// How many storage bindings a shader declares.
pub fn storage_bindings(wgsl: &str) -> usize {
    wgsl.matches("var<storage").count()
}

/// The whole shader of a validated kernel.
pub fn shader(k: &Kernel, tys: &[Ty]) -> String {
    let w = k.width;
    let s = sp(w);
    let f = s.f;
    let nb = k.bufs.len();
    let mut t = prelude(w);
    t.push_str(&params_decl(params_words(k)));
    let ew = words(w);
    // a float element at word `at` of `arr`
    let fload = |arr: &str, at: &str| match w {
        Width::F32 => format!("bitcast<f32>({arr}[{at}])"),
        Width::F64 => format!("bitcast<f64>(u64({arr}[{at}]) | (u64({arr}[{at} + 1u]) << 32u))"),
    };
    let ifr = |arr: &str, at: &str| format!("vec2<u32>({arr}[{at}], {arr}[{at} + 1u])");
    t.push_str(&format!(
        "\n@compute @workgroup_size({WG})\nfn main(@builtin(global_invocation_id) gid: vec3<u32>) {{\n    let lane = gid.x + gid.y * P(3);\n    if (lane >= P(2)) {{ return; }}\n    _ = inp[0];\n    bad = false;\n    let lo = vec2<u32>(P(0), P(1));\n    let i = add64(lo, vec2<u32>(lane, 0u));\n"
    ));
    // each written buffer's lane value
    for (b, buf) in k.bufs.iter().enumerate() {
        if buf.written {
            let at = format!("P({}) + lane * {ew}u", HDR + 4 * b);
            t.push_str(&format!("    var w{b}: {f} = {};\n", fload("outb", &at)));
        }
    }
    let uni = |u: u32| HDR + 4 * nb + 2 * u as usize;
    for (r, op) in k.ops.iter().enumerate() {
        let v = |x: u32| format!("v{x}");
        let line = match *op {
            Op::Load(b, off) => {
                if k.bufs[b as usize].written {
                    format!("let v{r} = chk(w{b});")
                } else {
                    let idx = format!("(i.x + {}u)", off as u32);
                    format!("let v{r} = chk({});", fload("inp", &format!("P({}) + {idx} * {ew}u", HDR + 4 * b as usize)))
                }
            }
            Op::LoadInt(b, off) => {
                let idx = format!("(i.x + {}u)", off as u32);
                format!("let v{r} = {};", ifr("inp", &format!("P({}) + {idx} * 2u", HDR + 4 * b as usize)))
            }
            Op::UniF(u) => {
                let at = uni(u);
                let x = match w {
                    Width::F32 => format!("bitcast<f32>(P({at}))"),
                    Width::F64 => format!("bitcast<f64>(u64(P({at})) | (u64(P({})) << 32u))", at + 1),
                };
                format!("let v{r} = chk({x});")
            }
            Op::UniI(u) => format!("let v{r} = vec2<u32>(P({}), P({}));", uni(u), uni(u) + 1),
            Op::UniB(u) => format!("let v{r} = P({}) != 0u;", uni(u)),
            Op::Len(b) => {
                let at = HDR + 4 * b as usize + 1;
                format!("let v{r} = vec2<u32>(P({at}), P({}));", at + 1)
            }
            Op::ConstF(x) => format!("let v{r} = chk({});", fconst(w, x)),
            Op::ConstI(x) => format!("let v{r} = vec2<u32>({:#x}u, {:#x}u);", x as u32, (x as u64 >> 32) as u32),
            Op::ConstB(x) => format!("let v{r} = {x};"),
            Op::Counter(off) => format!("let v{r} = add64(i, vec2<u32>({:#x}u, {:#x}u));", off as u32, (off as u64 >> 32) as u32),
            Op::Lane(off) => {
                let c = format!("add64(i, vec2<u32>({:#x}u, {:#x}u))", off as u32, (off as u64 >> 32) as u32);
                let lim = match w {
                    Width::F32 => " || bitcast<i32>(c.x) > 16777216 || bitcast<i32>(c.x) < -16777216",
                    Width::F64 => "",
                };
                format!("let c{r} = {c};\n    if (!small(c{r}){}) {{ bad = true; }}\n    let v{r} = {f}(bitcast<i32>(c{r}.x));", lim.replace("c.x", &format!("c{r}.x")))
            }
            Op::F(op, a, b) => {
                let (a, b) = (v(a), b.map(v).unwrap_or_default());
                let e = match op {
                    FOp::Add => format!("fadd({a}, {b})"),
                    FOp::Sub => format!("fsub({a}, {b})"),
                    FOp::Mul => format!("fmul({a}, {b})"),
                    FOp::Div => format!("chk(fdiv({a}, {b}))"),
                    FOp::Neg => format!("fneg({a})"),
                    FOp::Abs => format!("fabs({a})"),
                    FOp::Sqrt => format!("chk(fsqrt({a}))"),
                    FOp::Floor => format!("ffloor({a})"),
                    FOp::Ceil => format!("fceil({a})"),
                    FOp::Trunc => format!("ftrunc({a})"),
                    FOp::Round => format!("fround({a})"),
                    FOp::Min => format!("fmin({a}, {b})"),
                    FOp::Max => format!("fmax({a}, {b})"),
                    FOp::Copysign => format!("fcopysign({a}, {b})"),
                };
                format!("let v{r} = {e};")
            }
            Op::Cmp(c, a, b) => {
                let (x, y) = (v(a), v(b));
                let e = match tys[a as usize] {
                    Ty::I => match c {
                        CmpOp::Lt => format!("ilt({x}, {y})"),
                        CmpOp::Le => format!("!ilt({y}, {x})"),
                        CmpOp::Gt => format!("ilt({y}, {x})"),
                        CmpOp::Ge => format!("!ilt({x}, {y})"),
                        CmpOp::Eq => format!("ieq({x}, {y})"),
                        CmpOp::Ne => format!("!ieq({x}, {y})"),
                    },
                    _ => format!("{x} {} {y}", cmp_text(c)),
                };
                format!("let v{r} = {e};")
            }
            Op::Not(a) => format!("let v{r} = !{};", v(a)),
            Op::And(a, b) => format!("let v{r} = {} && {};", v(a), v(b)),
            Op::Or(a, b) => format!("let v{r} = {} || {};", v(a), v(b)),
            Op::Select(p, a, b) => format!("let v{r} = select({}, {}, {});", v(b), v(a), v(p)),
            Op::Store(b, x) => format!("w{b} = {};", v(x)),
        };
        let _ = writeln!(t, "    {line}");
    }
    t.push_str("    if (bad) {\n        flags[lane] = 1u;\n        return;\n    }\n");
    for (b, buf) in k.bufs.iter().enumerate() {
        if buf.written {
            let at = format!("P({}) + lane * {ew}u", HDR + 4 * b);
            match w {
                Width::F32 => t.push_str(&format!("    outb[{at}] = bitcast<u32>(w{b});\n")),
                Width::F64 => t.push_str(&format!(
                    "    let o{b} = {at};\n    let u{b} = bitcast<u64>(w{b});\n    outb[o{b}] = u32(u{b} & 0xfffffffflu);\n    outb[o{b} + 1u] = u32(u{b} >> 32u);\n"
                )),
            }
        }
    }
    t.push_str("}\n");
    t
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::kir::{Buf, Data};

    pub(crate) fn every_op(width: Width) -> Kernel {
        let n = 8usize;
        let fl = |f: &dyn Fn(usize) -> f64| Data::Float((0..n).map(|i| if width == Width::F32 { f(i) as f32 as f64 } else { f(i) }).collect());
        let mut ops = vec![Op::Load(0, 0), Op::Load(0, 1), Op::UniF(0), Op::ConstF(0.75), Op::LoadInt(2, 0), Op::UniI(1), Op::UniB(2), Op::Len(0), Op::ConstI(-3), Op::Counter(-1), Op::Lane(0), Op::ConstB(true)];
        for (j, f) in FOp::ALL.iter().enumerate() {
            ops.push(Op::F(*f, (j % 3) as u32, if f.binary() { Some(3) } else { None }));
        }
        let fl0 = ops.len() as u32 - 1;
        for c in CmpOp::ALL {
            ops.push(Op::Cmp(c, 0, 1));
            ops.push(Op::Cmp(c, 4, 5));
        }
        let b0 = ops.len() as u32 - 1;
        ops.extend([Op::Not(b0), Op::And(b0, 6), Op::Or(b0, 11)]);
        let p = ops.len() as u32 - 1;
        ops.extend([Op::Select(p, 0, fl0), Op::Select(p, 4, 8), Op::Load(1, 0)]);
        let s = ops.len() as u32 - 3;
        ops.extend([Op::Store(1, s), Op::Load(1, 0)]);
        let again = ops.len() as u32 - 1;
        ops.push(Op::Store(1, again));
        Kernel {
            width,
            lo: 0,
            n: (n - 1) as u32,
            bufs: vec![
                Buf { data: fl(&|i| 1.0 + i as f64 * 0.25), written: false },
                Buf { data: fl(&|i| -(i as f64)), written: true },
                Buf { data: Data::Int((0..n as i64).map(|i| i - 4).collect()), written: false },
            ],
            unis: vec![Uni::F(2.5), Uni::I(-7), Uni::B(true)],
            ops,
        }
    }

    #[test]
    fn packing_puts_every_buffer_and_uniform_where_the_shader_reads_it() {
        let k = every_op(Width::F64);
        let tys = crate::kir::validate(&k, &crate::caps::Caps::default()).expect("valid");
        let l = lower(&k, &tys).unwrap();
        // header, three buffer rows, three two-word uniforms
        assert_eq!(l.params.len(), HDR + 12 + 6);
        assert_eq!(&l.params[..4], &[0, 0, 7, WG]);
        // buffer 0 (8 f64) at 0, buffer 2 (8 i64) after it; buffer 1 is written: its 7 lanes at out 0
        assert_eq!(&l.params[4..8], &[0, 8, 0, 0]);
        assert_eq!(&l.params[8..12], &[0, 8, 0, 0]);
        assert_eq!(&l.params[12..16], &[16, 8, 0, 0]);
        assert_eq!(l.out.len(), 14);
        assert_eq!(l.inp.len(), 32);
        assert_eq!(&l.params[16..18], &[2.5f64.to_bits() as u32, (2.5f64.to_bits() >> 32) as u32]);
        assert_eq!(&l.params[18..20], &[(-7i64) as u32, u32::MAX]);
        let o = unpack(&k, &l, &l.out, &[0, 1, 0, 0, 0, 0, 0]);
        assert_eq!(o.outs, vec![(0..7).map(|i| -(i as f64)).collect::<Vec<_>>()]);
        assert_eq!(o.flags, vec![1]);
    }

    #[test]
    fn every_lane_count_tiles_within_the_per_dimension_limit_and_is_covered() {
        for n in [0u32, 1, 63, 64, 65, 65535 * WG - 1, 65535 * WG, 65535 * WG + 1, 65536 * WG, 65536 * WG + 77, 1 << 30, u32::MAX - 1, u32::MAX] {
            let (gx, gy) = tile(n);
            assert!(gx <= MAX_GROUPS_PER_DIM && gy <= MAX_GROUPS_PER_DIM, "n={n}: {gx} x {gy}");
            assert!(n == 0 || gx >= 1 && gy >= 1, "n={n}");
            assert!(gx as u64 * gy as u64 * WG as u64 >= n as u64, "n={n}: {gx} x {gy} covers too few lanes");
            // no whole spare row: the last row holds at least one needed group
            assert!(n == 0 || gx as u64 * (gy as u64 - 1) * (WG as u64) < n as u64, "n={n}: a spare row");
        }
    }

    #[test]
    fn a_launch_past_65535_groups_is_two_dimensional() {
        let mut k = every_op(Width::F32);
        let big = 65536 * WG as usize + 5;
        k.n = big as u32;
        for b in &mut k.bufs {
            b.data = match &b.data {
                Data::Float(_) => Data::Float(vec![1.0; big + 1]),
                Data::Int(_) => Data::Int(vec![1; big + 1]),
            };
        }
        let tys = crate::kir::validate(&k, &crate::caps::Caps { max_lanes: big as u64, ..Default::default() }).expect("valid");
        let l = lower(&k, &tys).unwrap();
        assert_eq!(l.groups, [65535, 2]);
        assert_eq!(l.params[3], 65535 * WG);
        assert!(l.groups[0] as u64 * l.groups[1] as u64 * WG as u64 >= big as u64);
    }

    /// Every shader the worker can make here: all ops, both widths, and the whole probe corpus.
    fn shaders() -> Vec<(Width, String)> {
        let mut v = Vec::new();
        for w in [Width::F32, Width::F64] {
            let k = every_op(w);
            let tys = crate::kir::validate(&k, &crate::caps::Caps::default()).expect("valid");
            v.push((w, shader(&k, &tys)));
            for c in crate::probe::corpus(w) {
                let tys = crate::kir::validate(&c.kernel, &crate::caps::Caps::default()).expect("valid");
                v.push((w, shader(&c.kernel, &tys)));
            }
        }
        v
    }

    fn module(w: Width, src: &str) -> (naga::Module, naga::valid::ModuleInfo) {
        use naga::valid::{Capabilities, ValidationFlags, Validator};
        let m = naga::front::wgsl::parse_str(src).unwrap_or_else(|e| panic!("{}\n{src}", e.emit_to_string(src)));
        // an f32 kernel needs no capability at all; an f64 one needs native 64-bit floats and integers, nothing else
        let caps = match w {
            Width::F32 => Capabilities::empty(),
            Width::F64 => Capabilities::FLOAT64 | Capabilities::SHADER_INT64,
        };
        let info = Validator::new(ValidationFlags::all(), caps).validate(&m).unwrap_or_else(|e| panic!("{:?}\n{}", e.as_inner(), e.emit_to_string(src)));
        (m, info)
    }

    #[test]
    fn a_load_from_a_written_buffer_is_checked_like_every_other_float_source() {
        for w in [Width::F32, Width::F64] {
            let c = crate::probe::corpus(w).into_iter().find(|c| c.what == "read back a written buffer").expect("the read-back case");
            let tys = crate::kir::validate(&c.kernel, &crate::caps::Caps::default()).expect("valid");
            let src = shader(&c.kernel, &tys);
            assert!(src.contains("let v0 = chk(w0);"), "{w:?}: a written-buffer load is not checked:\n{src}");
            assert!(!src.contains("let v0 = w0;"), "{w:?}");
        }
    }

    #[test]
    fn every_lowered_shader_is_valid_wgsl_and_needs_no_more_than_its_width() {
        for (w, src) in shaders() {
            module(w, &src);
        }
    }

    #[test]
    fn every_lowered_shader_translates_for_vulkan_dx12_and_metal_with_the_precise_patch() {
        for (w, src) in shaders() {
            let (m, info) = module(w, &src);
            // SPIR-V: every float add/sub/mul/div carries NoContraction (the carried naga patch; 42 = NoContraction)
            let spv = naga::back::spv::write_vec(&m, &info, &naga::back::spv::Options::default(), None).expect("spir-v");
            let decorations = spv.windows(3).filter(|x| x[0] == (3 << 16 | 71) && x[2] == 42).count();
            assert!(decorations > 10, "{w:?}: no NoContraction decorations: the workspace is not building the patched naga");
            // HLSL: float values are `precise` (shader model 6 for 64-bit integers)
            let opts = naga::back::hlsl::Options { shader_model: naga::back::hlsl::ShaderModel::V6_0, ..Default::default() };
            let mut hlsl = String::new();
            naga::back::hlsl::Writer::new(&mut hlsl, &opts, &Default::default()).write(&m, &info, None).expect("hlsl");
            assert!(hlsl.contains("precise "), "{w:?}: no `precise` in the HLSL");
            // Metal has no 64-bit floats: f32 only
            if w == Width::F32 {
                let mo = naga::back::msl::Options { lang_version: (2, 4), ..Default::default() };
                naga::back::msl::write_string(&m, &info, &mo, &Default::default()).expect("msl");
            }
        }
    }

    #[test]
    fn every_lowered_shader_declares_at_most_three_storage_bindings_and_params_as_a_uniform() {
        for (w, src) in shaders() {
            assert!(storage_bindings(&src) <= 3, "{w:?}: {} storage bindings:\n{src}", storage_bindings(&src));
            assert!(src.contains("var<uniform> params: array<vec4<u32>,"), "{w:?}: params is not a uniform array");
            assert!(!src.contains("var<storage, read> params"), "{w:?}");
        }
    }

    /// A kernel whose params are 4 + 4 + 2 = 10 words (not a multiple of 4); its last word is the high half of an
    /// integer uniform, so reading it wrongly changes the answer.
    pub(crate) fn ten_word_params() -> Kernel {
        let hi = 5i64 << 32 | 3;
        Kernel {
            width: Width::F32,
            lo: 0,
            n: 8,
            bufs: vec![Buf { data: Data::Float(vec![0.0; 9]), written: true }],
            unis: vec![Uni::I(hi)],
            ops: vec![Op::UniI(0), Op::ConstI(hi), Op::Cmp(CmpOp::Eq, 0, 1), Op::ConstF(1.0), Op::ConstF(7.0), Op::Select(2, 3, 4), Op::Store(0, 5)],
        }
    }

    #[test]
    fn params_that_are_not_a_multiple_of_four_words_pad_with_zero_and_keep_the_last_word() {
        let k = ten_word_params();
        let tys = crate::kir::validate(&k, &crate::caps::Caps::default()).expect("valid");
        let l = lower(&k, &tys).unwrap();
        assert_eq!(l.params.len(), 10);
        let u = uniform_words(&l.params);
        assert_eq!(u.len(), 12);
        assert_eq!(&u[..10], &l.params[..]);
        assert_eq!(u[9], 5, "the last real word is the integer's high half");
        assert_eq!(&u[10..], &[0, 0], "padding is zero");
        assert_eq!(uniform_bytes(10), 48);
        assert!(l.wgsl.contains("array<vec4<u32>, 3>"), "{}", l.wgsl);
        module(Width::F32, &l.wgsl);
        // the CPU reference answer is the matching branch
        let mut out = crate::kir::outputs(&k);
        let mut s = crate::kir::scratch();
        crate::kir::eval_lane(&k, 0, &mut out, crate::kir::EvalMode::default(), &mut s);
        assert_eq!(out[0][0], 1.0);
    }

    #[test]
    fn the_params_accessor_is_the_only_place_a_word_index_is_split() {
        for (_, src) in shaders() {
            let rest = src.replace("return params[i / 4u][i % 4u];", "");
            assert!(!rest.contains("params["), "a direct params index outside the accessor");
        }
    }
}
