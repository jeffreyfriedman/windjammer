//! The per-kernel WGSL: one compute entry `main` over the helpers, one lane per invocation.
//!
//! Bindings (group 0): 0 `kmeta` (`meta_words`), 1 `kflags` (`[count, lane...]`), then one `d{b}` per buffer the
//! kernel loads or stores, in buffer order. f32 floats travel as `array<u32>`, f64 floats and every integer as
//! `array<vec2<u32>>` (low word first), so no value is ever converted by the binding itself. A lane keeps its
//! stores in a private shadow and writes them back only if no guard fired; a flagged lane appends its index.

use super::{bound_buffers, plan, BARRIER_MUL, EXACT64_WGSL, EXACT_WGSL};
use crate::kir::{guard, BufKind, CmpOp, FOp, Kernel, Op, Width};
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

/// Emit the shader for a validated kernel.
pub fn emit(k: &Kernel) -> Shader {
    let w = k.width;
    let (p, fty, z) = match w {
        Width::F32 => ("ex32", "f32", "z"),
        Width::F64 => ("ex64", "f64", "z64"),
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
    s.push_str(EXACT_WGSL);
    s.push('\n');
    if w == Width::F64 {
        s.push_str(EXACT64_WGSL);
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
    let load_float = |b: u32, idx: &str| match w {
        Width::F32 => format!("bitcast<f32>(d{b}[{idx}])"),
        Width::F64 => format!("ex64_from(d{b}[{idx}])"),
    };
    let meta_float = |at: usize| match w {
        Width::F32 => format!("bitcast<f32>(kmeta[{at}])"),
        Width::F64 => format!("ex64_from(vec2<u32>(kmeta[{at}], kmeta[{}]))", at + 1),
    };
    for (b, st) in stored.iter().enumerate() {
        if *st {
            let _ = writeln!(s, "    var s{b}: {fty} = {};", load_float(b as u32, "i0"));
        }
    }
    let nunis = k.unis.len();
    let idx = |off: i64| format!("kmeta[3] + {}u + lane", off as u64 as u32);
    for (j, op) in k.ops.iter().enumerate() {
        let gs = plan(op);
        let v = |r: u32| format!("v{r}");
        let expr: Option<String> = match *op {
            Op::Load(b, off) => Some(if stored[b as usize] {
                format!("s{b}")
            } else {
                load_float(b, &idx(off))
            }),
            Op::LoadInt(b, off) => Some(format!("d{b}[{}]", idx(off))),
            Op::UniF(u) => Some(meta_float(8 + 2 * u as usize)),
            Op::UniI(u) => {
                let at = 8 + 2 * u as usize;
                Some(format!("vec2<u32>(kmeta[{at}], kmeta[{}])", at + 1))
            }
            Op::UniB(u) => Some(format!("kmeta[{}] != 0u", 8 + 2 * u as usize)),
            Op::Len(b) => {
                let at = 8 + 2 * nunis + 2 * b as usize;
                Some(format!("vec2<u32>(kmeta[{at}], kmeta[{}])", at + 1))
            }
            Op::ConstF(x) => Some(match w {
                Width::F32 => format!("bitcast<f32>({}u)", (x as f32).to_bits()),
                Width::F64 => format!("ex64_from({})", pair(x.to_bits())),
            }),
            Op::ConstI(x) => Some(pair(x as u64)),
            Op::ConstB(x) => Some(x.to_string()),
            Op::Counter(off) => Some(format!("exi_add(ii, {})", pair(off as u64))),
            Op::Lane(off) => {
                let _ = writeln!(
                    s,
                    "    let c{j}: vec2<u32> = exi_add(ii, {});",
                    pair(off as u64)
                );
                Some(format!("{p}_lane(c{j})"))
            }
            Op::F(f, a, b) => {
                let (a, b) = (v(a), b.map(v).unwrap_or_default());
                Some(match f {
                    FOp::Add => format!("{a} + {b}"),
                    FOp::Sub => format!("{a} - {b}"),
                    FOp::Mul if BARRIER_MUL => format!("{p}_opq({a} * {b}, {z})"),
                    FOp::Mul => format!("{a} * {b}"),
                    FOp::Div => format!("{p}_div({a}, {b}, {z})"),
                    FOp::Sqrt => format!("{p}_sqrt({a}, {z})"),
                    FOp::Neg => format!("{p}_neg({a})"),
                    FOp::Abs => format!("{p}_abs({a})"),
                    FOp::Floor => format!("{p}_floor({a})"),
                    FOp::Ceil => format!("{p}_ceil({a})"),
                    FOp::Trunc => format!("{p}_trunc({a})"),
                    FOp::Round => format!("{p}_round({a})"),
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
                let _ = writeln!(s, "    s{b} = {};", v(x));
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
                guard::LOAD | guard::RESULT => format!("{p}_special({r})"),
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
            let _ = match w {
                Width::F32 => writeln!(s, "    d{b}[i0] = bitcast<u32>(s{b});"),
                Width::F64 => writeln!(s, "    d{b}[i0] = ex64_to(s{b});"),
            };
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
