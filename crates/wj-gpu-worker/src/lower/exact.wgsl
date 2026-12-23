fn ex32_opq(x: f32, z: u32) -> f32 {
    return bitcast<f32>(bitcast<u32>(x) | z);
}

fn ex32_ebits(x: f32) -> i32 {
    return i32((bitcast<u32>(x) >> 23u) & 0xFFu);
}

fn ex32_special_bits(b: u32) -> bool {
    let e: u32 = (b >> 23u) & 0xFFu;
        return e == 0xFFu || (e == 0u && (b & 0x7FFFFFu) != 0u);
}

fn ex32_special(x: f32) -> bool {
    return ex32_special_bits(bitcast<u32>(x));
}

fn ex32_outside(e: i32) -> bool {
    return e < -74 || e > 111;
}

fn ex32_g_mul(a: f32, b: f32) -> bool {
    return a != 0.0 && b != 0.0 && ex32_ebits(a) + ex32_ebits(b) <= 129;
}

fn ex32_g_add(a: f32, b: f32, r: f32) -> bool {
    return r == 0.0 && a != -b;
}

fn ex32_g_sub(a: f32, b: f32, r: f32) -> bool {
    return r == 0.0 && a != b;
}

fn ex32_g_div(a: f32, b: f32) -> bool {
    if (b == 0.0) {
            return true;
        }
        if (a == 0.0) {
            return false;
        }
        let ea: i32 = ex32_ebits(a) - 127;
        let eb: i32 = ex32_ebits(b) - 127;
        return ex32_outside(ea) || ex32_outside(eb) || ex32_outside(ea - eb);
}

fn ex32_g_sqrt(x: f32) -> bool {
    if (x == 0.0) {
            return false;
        }
        return x < 0.0 || ex32_outside(ex32_ebits(x) - 127);
}

fn ex32_g_tie(a: f32, b: f32) -> bool {
    return a == b && bitcast<u32>(a) != bitcast<u32>(b);
}

fn ex32_hi(x: f32) -> f32 {
    return bitcast<f32>((bitcast<u32>(x) + 0x800u) & 0xFFFFF000u);
}

fn ex32_tperr(a: f32, b: f32, p: f32, z: u32) -> f32 {
    let ah: f32 = ex32_hi(a);
        let al: f32 = ex32_opq(a - ah, z);
        let bh: f32 = ex32_hi(b);
        let bl: f32 = ex32_opq(b - bh, z);
        let hh: f32 = ex32_opq(ah * bh, z);
        let hl: f32 = ex32_opq(ah * bl, z);
        let lh: f32 = ex32_opq(al * bh, z);
        let ll: f32 = ex32_opq(al * bl, z);
        let t1: f32 = ex32_opq(hh - p, z);
        let t2: f32 = ex32_opq(t1 + hl, z);
        let t3: f32 = ex32_opq(t2 + lh, z);
        return ex32_opq(t3 + ll, z);
}

fn ex32_resid(x: f32, y: f32, q: f32, z: u32) -> f32 {
    let p: f32 = ex32_opq(y * q, z);
        let e: f32 = ex32_tperr(y, q, p, z);
        return ex32_opq(ex32_opq(x - p, z) - e, z);
}

fn ex32_up(x: f32) -> f32 {
    return bitcast<f32>(bitcast<u32>(x) + 1u);
}

fn ex32_dn(x: f32) -> f32 {
    return bitcast<f32>(bitcast<u32>(x) - 1u);
}

fn ex32_ndiv(x: f32, y: f32) -> f32 {
    return x / y;
}

fn ex32_nsqrt(x: f32) -> f32 {
    return sqrt(x);
}

fn ex32_div(a: f32, b: f32, z: u32) -> f32 {
    let s: u32 = (bitcast<u32>(a) ^ bitcast<u32>(b)) & 0x80000000u;
        let x: f32 = bitcast<f32>(bitcast<u32>(a) & 0x7FFFFFFFu);
        let y: f32 = bitcast<f32>(bitcast<u32>(b) & 0x7FFFFFFFu);
        if (x == 0.0) {
            return bitcast<f32>(s);
        }
        var q: f32 = ex32_ndiv(x, y);
        q = ex32_opq(q + ex32_ndiv(ex32_resid(x, y, q, z), y), z);
        q = ex32_opq(q + ex32_ndiv(ex32_resid(x, y, q, z), y), z);
        let r: f32 = ex32_resid(x, y, q, z);
        let up: f32 = ex32_up(q);
        let dn: f32 = ex32_dn(q);
        let hu: f32 = ex32_opq(y * ex32_opq(ex32_opq(up - q, z) * 0.5, z), z);
        let hd: f32 = ex32_opq(y * ex32_opq(ex32_opq(q - dn, z) * 0.5, z), z);
        var o: f32 = q;
        if (r > hu) {
            o = up;
        }
        if (r < -hd) {
            o = dn;
        }
        return bitcast<f32>(bitcast<u32>(o) | s);
}

fn ex32_sqrt(x: f32, z: u32) -> f32 {
    if (x == 0.0) {
            return x;
        }
        var c: f32 = ex32_nsqrt(x);
        c = ex32_opq(c + ex32_ndiv(ex32_resid(x, c, c, z), ex32_opq(c + c, z)), z);
        c = ex32_opq(c + ex32_ndiv(ex32_resid(x, c, c, z), ex32_opq(c + c, z)), z);
        let up: f32 = ex32_up(c);
        let dn: f32 = ex32_dn(c);
        let pu: f32 = ex32_opq(c * up, z);
        let pd: f32 = ex32_opq(c * dn, z);
        var o: f32 = c;
        if (ex32_opq(x - pu, z) > ex32_tperr(c, up, pu, z)) {
            o = up;
        }
        if (ex32_opq(x - pd, z) <= ex32_tperr(c, dn, pd, z)) {
            o = dn;
        }
        return o;
}

fn ex32_neg(x: f32) -> f32 {
    return bitcast<f32>(bitcast<u32>(x) ^ 0x80000000u);
}

fn ex32_abs(x: f32) -> f32 {
    return bitcast<f32>(bitcast<u32>(x) & 0x7FFFFFFFu);
}

fn ex32_copysign(x: f32, y: f32) -> f32 {
    return bitcast<f32>((bitcast<u32>(x) & 0x7FFFFFFFu) | (bitcast<u32>(y) & 0x80000000u));
}

fn ex32_min(a: f32, b: f32) -> f32 {
    return select(b, a, a < b);
}

fn ex32_max(a: f32, b: f32) -> f32 {
    return select(b, a, a > b);
}

fn ex32_trunc(x: f32) -> f32 {
    let b: u32 = bitcast<u32>(x);
        let e: i32 = ex32_ebits(x) - 127;
        if (e < 0) {
            return bitcast<f32>(b & 0x80000000u);
        }
        if (e >= 23) {
            return x;
        }
        return bitcast<f32>(b & ~(0x7FFFFFu >> u32(e)));
}

fn ex32_floor(x: f32) -> f32 {
    let t: f32 = ex32_trunc(x);
        if (x < 0.0 && t != x) {
            return t - 1.0;
        }
        return t;
}

fn ex32_ceil(x: f32) -> f32 {
    let t: f32 = ex32_trunc(x);
        if (x > 0.0 && t != x) {
            return t + 1.0;
        }
        return t;
}

fn ex32_round(x: f32) -> f32 {
    let t: f32 = ex32_trunc(x);
        if (ex32_abs(x - t) >= 0.5) {
            return t + ex32_copysign(1.0, x);
        }
        return t;
}

fn ex32_lane(v: vec2<u32>) -> f32 {
    return f32(bitcast<i32>(v.x));
}

fn exi_add(a: vec2<u32>, b: vec2<u32>) -> vec2<u32> {
    let lo: u32 = a.x + b.x;
        return vec2<u32>(lo, a.y + b.y + select(0u, 1u, lo < a.x));
}

fn exi_lt(a: vec2<u32>, b: vec2<u32>) -> bool {
    if (a.y != b.y) {
            return bitcast<i32>(a.y) < bitcast<i32>(b.y);
        }
        return a.x < b.x;
}

fn exi_eq(a: vec2<u32>, b: vec2<u32>) -> bool {
    return a.x == b.x && a.y == b.y;
}

fn exi_within(v: vec2<u32>, lim: vec2<u32>) -> bool {
    let neg: vec2<u32> = exi_add(vec2<u32>(~lim.x, ~lim.y), vec2<u32>(1u, 0u));
        return !exi_lt(lim, v) && !exi_lt(v, neg);
}

