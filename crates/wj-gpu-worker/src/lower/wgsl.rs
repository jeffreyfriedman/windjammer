//! The per-kernel WGSL: one compute entry `main` over the helpers, one lane per invocation.
//!
//! Bindings (group 0): 0 `kmeta` (`meta_words`), 1 `kflags` (`[count, lane...]`), then one `d{b}` per buffer the
//! kernel loads or stores, in buffer order. f32 floats travel as `array<u32>`, f64 floats and every integer as
//! `array<vec2<u32>>` (low word first), so no value is ever converted by the binding itself. A lane keeps its
//! stores in a private shadow of raw words and writes them back only if no guard fired; a flagged lane appends its
//! index.
//!
//! Two rules keep a device from changing a result or hiding a guard (design `interp-gpu-offload-a1.md` §3.1, §3.2):
//! - Inputs stay words until their guard has read them. A load, a float uniform and a float constant are first bound
//!   as their raw word(s), the `load` guard is an integer predicate on those words (`ex32_special_bits`,
//!   `ex64_special_bits`), and only then are they bitcast to a float. A device that flushes subnormals (the T4 flushes
//!   f32) cannot flush an input before its guard sees it.
//! - Every arithmetic result is opaque. A sum, difference, floor, ceil, round and lane number passes through
//!   `{ex32,ex64}_opq` (products too, under `BARRIER_MUL`), so no compiler can reassociate across kernel ops: SPIR-V
//!   permits reassociation of any float op not decorated NoContraction.

use super::model::bounded;
use super::{bound_buffers, plan, BARRIER_MUL, EXACT64_WGSL, EXACT_WGSL};
use crate::kir::{guard, Bound, BufKind, CmpOp, FOp, Kernel, Native, Op, Width};
use std::fmt::Write;

/// A kernel's shader.
#[derive(Clone, Debug)]
pub struct Shader {
    pub source: String,
    /// The kernel buffer at each data binding (binding `2 + i` is buffer `bindings[i]`).
    pub bindings: Vec<u32>,
}

fn pair(v: u64) -> String {
    format!("vec2<u32>({}u, {}u)", v as u32, (v >> 32) as u32)
}

/// The helpers' native division and square root as `exact.wjsl` / `exact64.wgsl` define them: the device's own.
pub const NATIVE_DIV32: &str = "fn ex32_ndiv(x: f32, y: f32) -> f32 {\n    return x / y;\n}\n";
pub const NATIVE_DIV64: &str = "fn ex64_ndiv(x: f64, y: f64) -> f64 {\n    return x / y;\n}\n";
pub const NATIVE_SQRT32: &str = "fn ex32_nsqrt(x: f32) -> f32 {\n    return sqrt(x);\n}\n";
pub const NATIVE_SQRT64: &str = "fn ex64_nsqrt(x: f64) -> f64 {\n    return sqrt(x);\n}\n";

/// The `kir::Native::Div25Ulp` model in WGSL, the same as `model.rs`'s `ndiv`: a finite nonzero quotient is moved
/// `(bits(x) ^ bits(y)) % 5 - 2` ULP, so 4 in 5 quotients are wrong by 1 or 2 ULP. That is an error a real device
/// may make: WGSL allows 2.5 ULP for f32 division, and for f64 neither WGSL (whose core has no f64) nor Vulkan
/// ("the precision of double-precision instructions is at least that of single precision") requires a correctly
/// rounded division.
pub const DIV25ULP_DIV32: &str = "fn ex32_ndiv(x: f32, y: f32) -> f32 {
    let q: f32 = x / y;
    let b: u32 = bitcast<u32>(q);
    if (q == 0.0 || (b & 0x7F800000u) == 0x7F800000u) {
        return q;
    }
    return bitcast<f32>(b + (bitcast<u32>(x) ^ bitcast<u32>(y)) % 5u - 2u);
}
";
pub const DIV25ULP_DIV64: &str = "fn ex64_ndiv(x: f64, y: f64) -> f64 {
    let q: f64 = x / y;
    let b: u64 = bitcast<u64>(q);
    if (q == f64(0.0) || (b & 0x7FF0000000000000lu) == 0x7FF0000000000000lu) {
        return q;
    }
    return bitcast<f64>(b + (bitcast<u64>(x) ^ bitcast<u64>(y)) % 5lu - 2lu);
}
";

/// The `kir::Native::Bounded` model of the native division at f32: `model::bounded::div`, step for step, in u32
/// arithmetic only (no float op, so the modeled device is the same on every adapter). `{seed}` and `{bdiv}` are the
/// seed and the bound in units (`model::bounded::units`). The `ex32m_` helpers serve the f64 model too.
pub const BOUNDED_DIV32: &str = "fn ex32m_mix(v: u32) -> u32 {
    var x: u32 = v;
    x = x ^ (x >> 16u);
    x = x * 0x7FEB352Du;
    x = x ^ (x >> 15u);
    x = x * 0x846CA68Bu;
    return x ^ (x >> 16u);
}

fn ex32m_out(e: i32) -> bool {
    return e < -125 || e > 125;
}

fn ex32m_tobits(f: u32, e: i32) -> u32 {
    if (f >= 0x8000000u) {
        return (u32(e + 128) << 23u) + ((f >> 4u) - 0x800000u);
    }
    if (f >= 0x4000000u) {
        return (u32(e + 127) << 23u) + ((f >> 3u) - 0x800000u);
    }
    return (u32(e + 126) << 23u) + ((f >> 2u) - 0x800000u);
}

fn ex32m_pick(q: u32, sticky: bool, e: i32, units: u32, h: u32) -> u32 {
    var b: u32 = units;
    if (q == 0x4000000u && !sticky) {
        b = b >> 1u;
    }
    let hi: u32 = q + b;
    var fh: u32 = hi & ~7u;
    if (hi >= 0x8000000u) {
        fh = hi & ~15u;
    }
    let lo: u32 = q - b;
    var g: u32 = 8u;
    if (lo < 0x4000000u) {
        g = 4u;
    }
    var fl: u32 = (lo + g - 1u) & ~(g - 1u);
    if (sticky) {
        fl = (lo & ~(g - 1u)) + g;
    }
    let bl: u32 = ex32m_tobits(fl, e);
    let bh: u32 = ex32m_tobits(fh, e);
    let sel: u32 = h & 3u;
    if (sel == 0u) {
        return bl;
    }
    if (sel == 1u) {
        return bh;
    }
    return bl + (h >> 2u) % (bh - bl + 1u);
}

fn ex32_ndiv(x: f32, y: f32) -> f32 {
    let bx: u32 = bitcast<u32>(x);
    let by: u32 = bitcast<u32>(y);
    let s: u32 = (bx ^ by) & 0x80000000u;
    if ((bx & 0x7FFFFFFFu) == 0u) {
        return bitcast<f32>(s);
    }
    let ex: i32 = i32((bx >> 23u) & 0xFFu) - 127;
    let ey: i32 = i32((by >> 23u) & 0xFFu) - 127;
    let mx: u32 = (bx & 0x7FFFFFu) | 0x800000u;
    let my: u32 = (by & 0x7FFFFFu) | 0x800000u;
    var e: i32 = ex - ey;
    var n: u32 = 27u;
    if (mx < my) {
        e = e - 1;
        n = 28u;
    }
    var r: u32 = mx;
    var q: u32 = 0u;
    for (var i: u32 = 0u; i < n; i = i + 1u) {
        q = q << 1u;
        if (r >= my) {
            r = r - my;
            q = q | 1u;
        }
        r = r << 1u;
    }
    let h: u32 = ex32m_mix({seed}u ^ ex32m_mix(bx ^ ex32m_mix(by ^ 1u)));
    if (ex32m_out(ex) || ex32m_out(ey) || ex32m_out(e)) {
        return bitcast<f32>(s | ((bx & 0x7FFFFFFFu) ^ ((h | 1u) & 0x7FFFFFu)));
    }
    return bitcast<f32>(s | ex32m_pick(q, r != 0u, e, {bdiv}u, h));
}
";

/// The `kir::Native::Bounded` model of the native square root at f32 (`model::bounded::sqrt`); `{bsqrt}` is the
/// bound in units.
pub const BOUNDED_SQRT32: &str = "fn ex32_nsqrt(x: f32) -> f32 {
    let bx: u32 = bitcast<u32>(x);
    if ((bx & 0x7FFFFFFFu) == 0u) {
        return x;
    }
    let eu: i32 = i32((bx >> 23u) & 0xFFu) - 127;
    let mx: u32 = (bx & 0x7FFFFFu) | 0x800000u;
    var k: i32 = 29;
    if (((eu - 23 - k) & 1) != 0) {
        k = 30;
    }
    var r: u32 = 0u;
    var rem: u32 = 0u;
    for (var j: i32 = 26; j >= 0; j = j - 1) {
        let sh: i32 = 2 * j - k;
        var pair: u32 = 0u;
        if (sh >= 0) {
            pair = (mx >> u32(sh)) & 3u;
        } else if (sh == -1) {
            pair = (mx << 1u) & 3u;
        }
        rem = (rem << 2u) | pair;
        let t: u32 = (r << 2u) | 1u;
        r = r << 1u;
        if (rem >= t) {
            rem = rem - t;
            r = r | 1u;
        }
    }
    let e: i32 = ((eu - 23 - k) >> 1u) + 26;
    let h: u32 = ex32m_mix({seed}u ^ ex32m_mix(bx ^ 2u));
    if ((bx >> 31u) != 0u || ex32m_out(eu)) {
        return bitcast<f32>(bx ^ ((h | 1u) & 0x7FFFFFu));
    }
    return bitcast<f32>(ex32m_pick(r, rem != 0u, e, {bsqrt}u, h));
}
";

/// The `kir::Native::Bounded` model of the native division at f64 (`model::bounded::div`), in u64 and u32
/// arithmetic only.
pub const BOUNDED_DIV64: &str = "fn ex64m_tobits(f: u64, e: i32) -> u64 {
    if (f >= 0x100000000000000lu) {
        return (u64(u32(e + 1024)) << 52u) + ((f >> 4u) - 0x10000000000000lu);
    }
    if (f >= 0x80000000000000lu) {
        return (u64(u32(e + 1023)) << 52u) + ((f >> 3u) - 0x10000000000000lu);
    }
    return (u64(u32(e + 1022)) << 52u) + ((f >> 2u) - 0x10000000000000lu);
}

fn ex64m_pick(q: u64, sticky: bool, e: i32, units: u64, h: u32) -> u64 {
    var b: u64 = units;
    if (q == 0x80000000000000lu && !sticky) {
        b = b >> 1u;
    }
    let hi: u64 = q + b;
    var fh: u64 = hi & ~7lu;
    if (hi >= 0x100000000000000lu) {
        fh = hi & ~15lu;
    }
    let lo: u64 = q - b;
    var g: u64 = 8lu;
    if (lo < 0x80000000000000lu) {
        g = 4lu;
    }
    var fl: u64 = (lo + g - 1lu) & ~(g - 1lu);
    if (sticky) {
        fl = (lo & ~(g - 1lu)) + g;
    }
    let bl: u64 = ex64m_tobits(fl, e);
    let bh: u64 = ex64m_tobits(fh, e);
    let sel: u32 = h & 3u;
    if (sel == 0u) {
        return bl;
    }
    if (sel == 1u) {
        return bh;
    }
    let r: u64 = ((u64(ex32m_mix(h ^ 0x9E3779B9u)) << 32u) | u64(h)) >> 2u;
    return bl + r % (bh - bl + 1lu);
}

fn ex64m_lo(b: u64) -> u32 {
    return u32(b & 0xFFFFFFFFlu);
}

fn ex64m_hi(b: u64) -> u32 {
    return u32(b >> 32u);
}

fn ex64m_exp(b: u64) -> i32 {
    return i32(u32((b >> 52u) & 0x7FFlu)) - 1023;
}

fn ex64_ndiv(x: f64, y: f64) -> f64 {
    let bx: u64 = bitcast<u64>(x);
    let by: u64 = bitcast<u64>(y);
    let s: u64 = (bx ^ by) & 0x8000000000000000lu;
    if ((bx & 0x7FFFFFFFFFFFFFFFlu) == 0lu) {
        return bitcast<f64>(s);
    }
    let ex: i32 = ex64m_exp(bx);
    let ey: i32 = ex64m_exp(by);
    let mx: u64 = (bx & 0xFFFFFFFFFFFFFlu) | 0x10000000000000lu;
    let my: u64 = (by & 0xFFFFFFFFFFFFFlu) | 0x10000000000000lu;
    var e: i32 = ex - ey;
    var n: u32 = 56u;
    if (mx < my) {
        e = e - 1;
        n = 57u;
    }
    var r: u64 = mx;
    var q: u64 = 0lu;
    for (var i: u32 = 0u; i < n; i = i + 1u) {
        q = q << 1u;
        if (r >= my) {
            r = r - my;
            q = q | 1lu;
        }
        r = r << 1u;
    }
    let h: u32 = ex32m_mix({seed}u ^ ex32m_mix(ex64m_lo(bx) ^ ex32m_mix(ex64m_hi(bx) ^ ex32m_mix(ex64m_lo(by)
        ^ ex32m_mix(ex64m_hi(by) ^ 1u)))));
    if (ex32m_out(ex) || ex32m_out(ey) || ex32m_out(e)) {
        return bitcast<f64>(s | ((bx & 0x7FFFFFFFFFFFFFFFlu) ^ (u64((h | 1u) & 0x7FFFFFu) << 29u)));
    }
    return bitcast<f64>(s | ex64m_pick(q, r != 0lu, e, {bdiv}lu, h));
}
";

/// The `kir::Native::Bounded` model of the native square root at f64 (`model::bounded::sqrt`).
pub const BOUNDED_SQRT64: &str = "fn ex64_nsqrt(x: f64) -> f64 {
    let bx: u64 = bitcast<u64>(x);
    if ((bx & 0x7FFFFFFFFFFFFFFFlu) == 0lu) {
        return x;
    }
    let eu: i32 = ex64m_exp(bx);
    let mx: u64 = (bx & 0xFFFFFFFFFFFFFlu) | 0x10000000000000lu;
    var k: i32 = 58;
    if (((eu - 52 - k) & 1) != 0) {
        k = 59;
    }
    var r: u64 = 0lu;
    var rem: u64 = 0lu;
    for (var j: i32 = 55; j >= 0; j = j - 1) {
        let sh: i32 = 2 * j - k;
        var pair: u64 = 0lu;
        if (sh >= 0) {
            pair = (mx >> u32(sh)) & 3lu;
        } else if (sh == -1) {
            pair = (mx << 1u) & 3lu;
        }
        rem = (rem << 2u) | pair;
        let t: u64 = (r << 2u) | 1lu;
        r = r << 1u;
        if (rem >= t) {
            rem = rem - t;
            r = r | 1lu;
        }
    }
    let e: i32 = ((eu - 52 - k) >> 1u) + 55;
    let h: u32 = ex32m_mix({seed}u ^ ex32m_mix(ex64m_lo(bx) ^ ex32m_mix(ex64m_hi(bx) ^ 2u)));
    if ((bx >> 63u) != 0lu || ex32m_out(eu)) {
        return bitcast<f64>(bx ^ (u64((h | 1u) & 0x7FFFFFu) << 29u));
    }
    return bitcast<f64>(ex64m_pick(r, rem != 0lu, e, {bsqrt}lu, h));
}
";

/// The four `kir::Native::Bounded` model functions for bound `b`: (f32 division, f32 square root, f64 division,
/// f64 square root).
pub fn bounded_models(b: Bound) -> [String; 4] {
    let fill = |src: &str, fmt: &bounded::Fmt| {
        src.replace("{seed}", &b.seed.to_string())
            .replace(
                "{bdiv}",
                &bounded::units(fmt, b.div_half_ulps, b.precision).to_string(),
            )
            .replace(
                "{bsqrt}",
                &bounded::units(fmt, b.sqrt_half_ulps, b.precision).to_string(),
            )
    };
    [
        fill(BOUNDED_DIV32, &bounded::F32),
        fill(BOUNDED_SQRT32, &bounded::F32),
        fill(BOUNDED_DIV64, &bounded::F64),
        fill(BOUNDED_SQRT64, &bounded::F64),
    ]
}

/// The helpers with their native division and square root as `native` models them. `Exact` (the device as it is),
/// `Div25Ulp` and `Bounded` have a WGSL model; the other faults are modeled by the fake device alone.
pub fn helpers(native: Native) -> (String, String) {
    // A checkout with CRLF line ends must swap the same text.
    let lf = |src: &str| src.replace("\r\n", "\n");
    let swap = |src: &str, exact: &str, model: &str| {
        let src = lf(src);
        assert_eq!(
            src.matches(exact).count(),
            1,
            "the helpers define each native op once, as the device's own `x / y` or `sqrt(x)`"
        );
        src.replace(exact, model)
    };
    match native {
        Native::Exact => (lf(EXACT_WGSL), lf(EXACT64_WGSL)),
        Native::Div25Ulp => (
            swap(EXACT_WGSL, NATIVE_DIV32, DIV25ULP_DIV32),
            swap(EXACT64_WGSL, NATIVE_DIV64, DIV25ULP_DIV64),
        ),
        Native::Bounded(b) => {
            let [d32, s32, d64, s64] = bounded_models(b);
            (
                swap(&swap(EXACT_WGSL, NATIVE_DIV32, &d32), NATIVE_SQRT32, &s32),
                swap(&swap(EXACT64_WGSL, NATIVE_DIV64, &d64), NATIVE_SQRT64, &s64),
            )
        }
        other => panic!("no WGSL model of the native fault {other:?}"),
    }
}

/// Emit the shader for a validated kernel.
pub fn emit(k: &Kernel) -> Shader {
    emit_over(k, Native::Exact)
}

/// Emit the shader over a modeled native division and square root (`helpers`): a test proves on any adapter, a
/// correctly rounded one included, that the residual steps repair an inexact native op bit for bit.
pub fn emit_over(k: &Kernel, native: Native) -> Shader {
    let w = k.width;
    let (p, z) = match w {
        Width::F32 => ("ex32", "z"),
        Width::F64 => ("ex64", "z64"),
    };
    let bindings = bound_buffers(k);
    let stored: Vec<bool> = (0..k.bufs.len())
        .map(|b| {
            k.ops
                .iter()
                .any(|op| matches!(op, Op::Store(s, _) if *s as usize == b))
        })
        .collect();
    let float_elem = match w {
        Width::F32 => "u32",
        Width::F64 => "vec2<u32>",
    };
    let mut s = String::new();
    let (exact32, exact64) = helpers(native);
    s.push_str(&exact32);
    s.push('\n');
    if w == Width::F64 {
        s.push_str(&exact64);
        s.push('\n');
    }
    s.push_str("@group(0) @binding(0) var<storage, read> kmeta: array<u32>;\n");
    s.push_str("@group(0) @binding(1) var<storage, read_write> kflags: array<atomic<u32>>;\n");
    for (i, b) in bindings.iter().enumerate() {
        let buf = &k.bufs[*b as usize];
        let elem = match buf.data.kind() {
            BufKind::Float => float_elem,
            BufKind::Int => "vec2<u32>",
        };
        let access = if buf.written { "read_write" } else { "read" };
        let _ = writeln!(
            s,
            "@group(0) @binding({}) var<storage, {access}> d{b}: array<{elem}>;",
            2 + i
        );
    }
    s.push_str("\n@compute @workgroup_size(64)\nfn main(@builtin(global_invocation_id) gid: vec3<u32>) {\n");
    s.push_str("    let lane: u32 = gid.x + gid.y * kmeta[2] * 64u;\n");
    s.push_str("    if (lane >= kmeta[1]) {\n        return;\n    }\n");
    s.push_str("    let z: u32 = kmeta[0];\n");
    if w == Width::F64 {
        s.push_str("    let z64: u64 = u64(z);\n");
    }
    s.push_str(
        "    let ii: vec2<u32> = exi_add(vec2<u32>(kmeta[3], kmeta[4]), vec2<u32>(lane, 0u));\n",
    );
    s.push_str("    let i0: u32 = kmeta[3] + lane;\n");
    s.push_str("    var bad: bool = false;\n");
    let meta_words_at = |at: usize| match w {
        Width::F32 => format!("kmeta[{at}]"),
        Width::F64 => format!("vec2<u32>(kmeta[{at}], kmeta[{}])", at + 1),
    };
    let (wty, from_words, to_words) = match w {
        Width::F32 => ("u32", "bitcast<f32>", "bitcast<u32>"),
        Width::F64 => ("vec2<u32>", "ex64_from", "ex64_to"),
    };
    for (b, st) in stored.iter().enumerate() {
        if *st {
            let _ = writeln!(s, "    var s{b}: {wty} = d{b}[i0];");
        }
    }
    let nunis = k.unis.len();
    let idx = |off: i64| format!("kmeta[3] + {}u + lane", off as u64 as u32);
    for (j, op) in k.ops.iter().enumerate() {
        let gs = plan(op);
        let v = |r: u32| format!("v{r}");
        let expr: Option<String> = match *op {
            Op::Load(b, off) => {
                let words = if stored[b as usize] {
                    format!("s{b}")
                } else {
                    format!("d{b}[{}]", idx(off))
                };
                let _ = writeln!(s, "    let w{j}: {wty} = {words};");
                Some(format!("{from_words}(w{j})"))
            }
            Op::LoadInt(b, off) => Some(format!("d{b}[{}]", idx(off))),
            Op::UniF(u) => {
                let _ = writeln!(
                    s,
                    "    let w{j}: {wty} = {};",
                    meta_words_at(8 + 2 * u as usize)
                );
                Some(format!("{from_words}(w{j})"))
            }
            Op::UniI(u) => {
                let at = 8 + 2 * u as usize;
                Some(format!("vec2<u32>(kmeta[{at}], kmeta[{}])", at + 1))
            }
            Op::UniB(u) => Some(format!("kmeta[{}] != 0u", 8 + 2 * u as usize)),
            Op::Len(b) => {
                let at = 8 + 2 * nunis + 2 * b as usize;
                Some(format!("vec2<u32>(kmeta[{at}], kmeta[{}])", at + 1))
            }
            Op::ConstF(x) => {
                let words = match w {
                    Width::F32 => format!("{}u", (x as f32).to_bits()),
                    Width::F64 => pair(x.to_bits()),
                };
                let _ = writeln!(s, "    let w{j}: {wty} = {words};");
                Some(format!("{from_words}(w{j})"))
            }
            Op::ConstI(x) => Some(pair(x as u64)),
            Op::ConstB(x) => Some(x.to_string()),
            Op::Counter(off) => Some(format!("exi_add(ii, {})", pair(off as u64))),
            Op::Lane(off) => {
                let _ = writeln!(
                    s,
                    "    let c{j}: vec2<u32> = exi_add(ii, {});",
                    pair(off as u64)
                );
                Some(format!("{p}_opq({p}_lane(c{j}), {z})"))
            }
            Op::F(f, a, b) => {
                let (a, b) = (v(a), b.map(v).unwrap_or_default());
                Some(match f {
                    FOp::Add => format!("{p}_opq({a} + {b}, {z})"),
                    FOp::Sub => format!("{p}_opq({a} - {b}, {z})"),
                    FOp::Mul if BARRIER_MUL => format!("{p}_opq({a} * {b}, {z})"),
                    FOp::Mul => format!("{a} * {b}"),
                    FOp::Div => format!("{p}_div({a}, {b}, {z})"),
                    FOp::Sqrt => format!("{p}_sqrt({a}, {z})"),
                    FOp::Neg => format!("{p}_neg({a})"),
                    FOp::Abs => format!("{p}_abs({a})"),
                    FOp::Floor => format!("{p}_opq({p}_floor({a}), {z})"),
                    FOp::Ceil => format!("{p}_opq({p}_ceil({a}), {z})"),
                    FOp::Trunc => format!("{p}_trunc({a})"),
                    FOp::Round => format!("{p}_opq({p}_round({a}), {z})"),
                    FOp::Min => format!("{p}_min({a}, {b})"),
                    FOp::Max => format!("{p}_max({a}, {b})"),
                    FOp::Copysign => format!("{p}_copysign({a}, {b})"),
                })
            }
            Op::Cmp(c, a, b) => {
                let int = is_int(k, a);
                let (a, b) = (v(a), v(b));
                Some(if int {
                    match c {
                        CmpOp::Lt => format!("exi_lt({a}, {b})"),
                        CmpOp::Le => format!("!exi_lt({b}, {a})"),
                        CmpOp::Gt => format!("exi_lt({b}, {a})"),
                        CmpOp::Ge => format!("!exi_lt({a}, {b})"),
                        CmpOp::Eq => format!("exi_eq({a}, {b})"),
                        CmpOp::Ne => format!("!exi_eq({a}, {b})"),
                    }
                } else {
                    let o = match c {
                        CmpOp::Lt => "<",
                        CmpOp::Le => "<=",
                        CmpOp::Gt => ">",
                        CmpOp::Ge => ">=",
                        CmpOp::Eq => "==",
                        CmpOp::Ne => "!=",
                    };
                    format!("{a} {o} {b}")
                })
            }
            Op::Not(a) => Some(format!("!{}", v(a))),
            Op::And(a, b) => Some(format!("{} && {}", v(a), v(b))),
            Op::Or(a, b) => Some(format!("{} || {}", v(a), v(b))),
            Op::Select(c, a, b) => Some(format!("select({}, {}, {})", v(b), v(a), v(c))),
            Op::Store(b, x) => {
                let _ = writeln!(s, "    s{b} = {to_words}({});", v(x));
                None
            }
        };
        let Some(expr) = expr else { continue };
        let _ = writeln!(s, "    let v{j} = {expr};");
        let mut checks: Vec<String> = Vec::new();
        let r = format!("v{j}");
        let (a, b) = match *op {
            Op::F(_, a, b) => (
                format!("v{a}"),
                b.map(|b| format!("v{b}")).unwrap_or_default(),
            ),
            _ => (String::new(), String::new()),
        };
        for bit in (0..16).map(|i| 1u16 << i).filter(|bit| gs & bit != 0) {
            checks.push(match bit {
                // The load guard reads the input's words (bound above as `w{j}`), never the float.
                guard::LOAD => format!("{p}_special_bits(w{j})"),
                guard::RESULT => format!("{p}_special({r})"),
                guard::MUL_UNDERFLOW => format!("{p}_g_mul({a}, {b})"),
                guard::ADD_ZERO => format!("{p}_g_add({a}, {b}, {r})"),
                guard::SUB_ZERO => format!("{p}_g_sub({a}, {b}, {r})"),
                guard::DIV_RANGE => format!("{p}_g_div({a}, {b})"),
                guard::SQRT_RANGE => format!("{p}_g_sqrt({a})"),
                guard::SIGNED_ZERO_TIE => format!("{p}_g_tie({a}, {b})"),
                guard::LANE_RANGE => {
                    let lim = crate::kir::lane_limit(w) as u64;
                    format!("!exi_within(c{j}, {})", pair(lim))
                }
                other => unreachable!("guard bit {other} has no lowering"),
            });
        }
        if !checks.is_empty() {
            let _ = writeln!(s, "    bad = bad || {};", checks.join(" || "));
        }
    }
    s.push_str("    if (bad) {\n");
    s.push_str("        let c: u32 = atomicAdd(&kflags[0], 1u);\n");
    s.push_str(
        "        if (c < kmeta[5]) {\n            atomicStore(&kflags[c + 1u], lane);\n        }\n",
    );
    s.push_str("        return;\n    }\n");
    for (b, st) in stored.iter().enumerate() {
        if *st {
            let _ = writeln!(s, "    d{b}[i0] = s{b};");
        }
    }
    s.push_str("}\n");
    Shader {
        source: s,
        bindings,
    }
}

/// Whether op `r` yields an integer (Select passes its operands' type through).
fn is_int(k: &Kernel, r: u32) -> bool {
    match k.ops[r as usize] {
        Op::LoadInt(..) | Op::UniI(_) | Op::Len(_) | Op::ConstI(_) | Op::Counter(_) => true,
        Op::Select(_, a, _) => is_int(k, a),
        _ => false,
    }
}
