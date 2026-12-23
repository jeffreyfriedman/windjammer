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

use super::{bound_buffers, plan, BARRIER_MUL, EXACT64_WGSL, EXACT_WGSL};
use crate::kir::{guard, BufKind, CmpOp, FOp, Kernel, Native, Op, Width};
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

/// The helpers' native division as `exact.wjsl` / `exact64.wgsl` define it: the device's own `/`.
pub const NATIVE_DIV32: &str = "fn ex32_ndiv(x: f32, y: f32) -> f32 {\n    return x / y;\n}\n";
pub const NATIVE_DIV64: &str = "fn ex64_ndiv(x: f64, y: f64) -> f64 {\n    return x / y;\n}\n";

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

/// The helpers with their native division as `native` models it. Only `Exact` (the device as it is) and `Div25Ulp`
/// have a WGSL model; the other faults are modeled by the fake device alone.
pub fn helpers(native: Native) -> (String, String) {
    // A checkout with CRLF line ends must swap the same text.
    let lf = |src: &str| src.replace("\r\n", "\n");
    let swap = |src: &str, exact: &str, model: &str| {
        let src = lf(src);
        assert_eq!(
            src.matches(exact).count(),
            1,
            "the helpers define their native division once, as `x / y`"
        );
        src.replace(exact, model)
    };
    match native {
        Native::Exact => (lf(EXACT_WGSL), lf(EXACT64_WGSL)),
        Native::Div25Ulp => (
            swap(EXACT_WGSL, NATIVE_DIV32, DIV25ULP_DIV32),
            swap(EXACT64_WGSL, NATIVE_DIV64, DIV25ULP_DIV64),
        ),
        other => panic!("no WGSL model of the native fault {other:?}"),
    }
}

/// Emit the shader for a validated kernel.
pub fn emit(k: &Kernel) -> Shader {
    emit_over(k, Native::Exact)
}

/// Emit the shader over a modeled native division (`helpers`): a test proves on any adapter, a correctly rounded
/// one included, that the residual steps repair an inexact native division bit for bit.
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
