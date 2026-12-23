// The exact lowering's f64 helpers: the same algorithms as the f32 helpers in exact.wjsl, at 53 bits.
// Hand-written WGSL, not WJSL: WJSL has no 64-bit integer type yet, and WGSL reaches an f64's bits only through
// bitcast to and from u64 (adapter features shader-f64 and shader-int64). Mirror of src/lower/model.rs.
// As in exact.wjsl, every product and every sum or difference inside a helper passes through `ex64_opq`, so no
// compiler can contract or reassociate it (SPIR-V allows both on any op not decorated NoContraction), and the load
// guard reads a load's raw words (`ex64_special_bits`).

fn ex64_from(w: vec2<u32>) -> f64 {
    return bitcast<f64>((u64(w.y) << 32u) | u64(w.x));
}

fn ex64_to(x: f64) -> vec2<u32> {
    let b: u64 = bitcast<u64>(x);
    return vec2<u32>(u32(b & 0xFFFFFFFFlu), u32(b >> 32u));
}

fn ex64_opq(x: f64, z: u64) -> f64 {
    return bitcast<f64>(bitcast<u64>(x) | z);
}

fn ex64_ebits(x: f64) -> i32 {
    return i32((bitcast<u64>(x) >> 52u) & 0x7FFlu);
}

fn ex64_special(x: f64) -> bool {
    let b: u64 = bitcast<u64>(x);
    let e: u64 = (b >> 52u) & 0x7FFlu;
    return e == 0x7FFlu || (e == 0lu && (b & 0xFFFFFFFFFFFFFlu) != 0lu);
}

// The same predicate on a value's raw words (low word first), before it is ever an f64.
fn ex64_special_bits(w: vec2<u32>) -> bool {
    let e: u32 = (w.y >> 20u) & 0x7FFu;
    return e == 0x7FFu || (e == 0u && ((w.y & 0xFFFFFu) | w.x) != 0u);
}

fn ex64_outside(e: i32) -> bool {
    return e < -912 || e > 992;
}

fn ex64_g_mul(a: f64, b: f64) -> bool {
    return a != f64(0.0) && b != f64(0.0) && ex64_ebits(a) + ex64_ebits(b) <= 1025;
}

fn ex64_g_add(a: f64, b: f64, r: f64) -> bool {
    return r == f64(0.0) && a != -b;
}

fn ex64_g_sub(a: f64, b: f64, r: f64) -> bool {
    return r == f64(0.0) && a != b;
}

fn ex64_g_div(a: f64, b: f64) -> bool {
    if (b == f64(0.0)) {
        return true;
    }
    if (a == f64(0.0)) {
        return false;
    }
    let ea: i32 = ex64_ebits(a) - 1023;
    let eb: i32 = ex64_ebits(b) - 1023;
    return ex64_outside(ea) || ex64_outside(eb) || ex64_outside(ea - eb);
}

fn ex64_g_sqrt(x: f64) -> bool {
    if (x == f64(0.0)) {
        return false;
    }
    return x < f64(0.0) || ex64_outside(ex64_ebits(x) - 1023);
}

fn ex64_g_tie(a: f64, b: f64) -> bool {
    return a == b && bitcast<u64>(a) != bitcast<u64>(b);
}

fn ex64_hi(x: f64) -> f64 {
    return bitcast<f64>((bitcast<u64>(x) + 0x4000000lu) & 0xFFFFFFFFF8000000lu);
}

fn ex64_tperr(a: f64, b: f64, p: f64, z: u64) -> f64 {
    let ah: f64 = ex64_hi(a);
    let al: f64 = ex64_opq(a - ah, z);
    let bh: f64 = ex64_hi(b);
    let bl: f64 = ex64_opq(b - bh, z);
    let hh: f64 = ex64_opq(ah * bh, z);
    let hl: f64 = ex64_opq(ah * bl, z);
    let lh: f64 = ex64_opq(al * bh, z);
    let ll: f64 = ex64_opq(al * bl, z);
    let t1: f64 = ex64_opq(hh - p, z);
    let t2: f64 = ex64_opq(t1 + hl, z);
    let t3: f64 = ex64_opq(t2 + lh, z);
    return ex64_opq(t3 + ll, z);
}

fn ex64_resid(x: f64, y: f64, q: f64, z: u64) -> f64 {
    let p: f64 = ex64_opq(y * q, z);
    let e: f64 = ex64_tperr(y, q, p, z);
    return ex64_opq(ex64_opq(x - p, z) - e, z);
}

fn ex64_up(x: f64) -> f64 {
    return bitcast<f64>(bitcast<u64>(x) + 1lu);
}

fn ex64_dn(x: f64) -> f64 {
    return bitcast<f64>(bitcast<u64>(x) - 1lu);
}

// The device's native division: the one inexact primitive the residual steps repair. The lowering swaps this
// definition for a modeled inexact division under test (`wgsl::emit_over`), so the repair is proven on any adapter.
fn ex64_ndiv(x: f64, y: f64) -> f64 {
    return x / y;
}

fn ex64_div(a: f64, b: f64, z: u64) -> f64 {
    let s: u64 = (bitcast<u64>(a) ^ bitcast<u64>(b)) & 0x8000000000000000lu;
    let x: f64 = bitcast<f64>(bitcast<u64>(a) & 0x7FFFFFFFFFFFFFFFlu);
    let y: f64 = bitcast<f64>(bitcast<u64>(b) & 0x7FFFFFFFFFFFFFFFlu);
    if (x == f64(0.0)) {
        return bitcast<f64>(s);
    }
    var q: f64 = ex64_ndiv(x, y);
    q = ex64_opq(q + ex64_ndiv(ex64_resid(x, y, q, z), y), z);
    q = ex64_opq(q + ex64_ndiv(ex64_resid(x, y, q, z), y), z);
    let r: f64 = ex64_resid(x, y, q, z);
    let up: f64 = ex64_up(q);
    let dn: f64 = ex64_dn(q);
    let hu: f64 = ex64_opq(y * ex64_opq(ex64_opq(up - q, z) * f64(0.5), z), z);
    let hd: f64 = ex64_opq(y * ex64_opq(ex64_opq(q - dn, z) * f64(0.5), z), z);
    var o: f64 = q;
    if (r > hu) {
        o = up;
    }
    if (r < -hd) {
        o = dn;
    }
    return bitcast<f64>(bitcast<u64>(o) | s);
}

fn ex64_sqrt(x: f64, z: u64) -> f64 {
    if (x == f64(0.0)) {
        return x;
    }
    var c: f64 = sqrt(x);
    c = ex64_opq(c + ex64_ndiv(ex64_resid(x, c, c, z), ex64_opq(c + c, z)), z);
    c = ex64_opq(c + ex64_ndiv(ex64_resid(x, c, c, z), ex64_opq(c + c, z)), z);
    let up: f64 = ex64_up(c);
    let dn: f64 = ex64_dn(c);
    let pu: f64 = ex64_opq(c * up, z);
    let pd: f64 = ex64_opq(c * dn, z);
    var o: f64 = c;
    if (ex64_opq(x - pu, z) > ex64_tperr(c, up, pu, z)) {
        o = up;
    }
    if (ex64_opq(x - pd, z) <= ex64_tperr(c, dn, pd, z)) {
        o = dn;
    }
    return o;
}

fn ex64_neg(x: f64) -> f64 {
    return bitcast<f64>(bitcast<u64>(x) ^ 0x8000000000000000lu);
}

fn ex64_abs(x: f64) -> f64 {
    return bitcast<f64>(bitcast<u64>(x) & 0x7FFFFFFFFFFFFFFFlu);
}

fn ex64_copysign(x: f64, y: f64) -> f64 {
    return bitcast<f64>((bitcast<u64>(x) & 0x7FFFFFFFFFFFFFFFlu) | (bitcast<u64>(y) & 0x8000000000000000lu));
}

fn ex64_min(a: f64, b: f64) -> f64 {
    return select(b, a, a < b);
}

fn ex64_max(a: f64, b: f64) -> f64 {
    return select(b, a, a > b);
}

fn ex64_trunc(x: f64) -> f64 {
    let b: u64 = bitcast<u64>(x);
    let e: i32 = ex64_ebits(x) - 1023;
    if (e < 0) {
        return bitcast<f64>(b & 0x8000000000000000lu);
    }
    if (e >= 52) {
        return x;
    }
    return bitcast<f64>(b & ~(0xFFFFFFFFFFFFFlu >> u32(e)));
}

fn ex64_floor(x: f64) -> f64 {
    let t: f64 = ex64_trunc(x);
    if (x < f64(0.0) && t != x) {
        return t - f64(1.0);
    }
    return t;
}

fn ex64_ceil(x: f64) -> f64 {
    let t: f64 = ex64_trunc(x);
    if (x > f64(0.0) && t != x) {
        return t + f64(1.0);
    }
    return t;
}

fn ex64_round(x: f64) -> f64 {
    let t: f64 = ex64_trunc(x);
    if (ex64_abs(x - t) >= f64(0.5)) {
        return t + ex64_copysign(f64(1.0), x);
    }
    return t;
}

fn ex64_lane(v: vec2<u32>) -> f64 {
    return f64(bitcast<i32>(v.y)) * f64(4294967296.0) + f64(v.x);
}
