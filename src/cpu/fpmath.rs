//! Elementary functions in 128-bit precision, used by the 68882 emulation.

use super::f80::{self, Big, Env, F80};
use std::cmp::Ordering;

pub const BIG_PI: Big = Big { sign: false, e: 1, m: 0xc90fdaa22168c234c4c6628b80dc1cd1 };
pub const BIG_LN2: Big = Big { sign: false, e: -1, m: 0xb17217f7d1cf79abc9e3b39803f2f6af };
pub const BIG_LOG2E: Big = Big { sign: false, e: 0, m: 0xb8aa3b295c17f0bbbe87fed0691d3e88 };
pub const BIG_LN10: Big = Big { sign: false, e: 1, m: 0x935d8dddaaa8ac16ea56d62b82d30a28 };

pub enum RemOut {
    Pos(u64),
    Neg(u64),
}

/// Remainder of (a * 2^d) / b for significands a, b; returns remainder
/// (scaled like b) and the quotient's low bits.
pub fn rem_core(a: u64, b: u64, d: u32, ieee: bool) -> (RemOut, u64) {
    let mut r: u128 = a as u128;
    let bb = b as u128;
    let mut q: u64 = 0;
    for k in (0..=d).rev() {
        q <<= 1;
        if r >= bb {
            r -= bb;
            q |= 1;
        }
        if k > 0 {
            r <<= 1;
        }
    }
    if ieee {
        // round quotient to nearest even
        let twice = r << 1;
        if twice > bb || (twice == bb && q & 1 != 0) {
            q = q.wrapping_add(1);
            return (RemOut::Neg((bb - r) as u64), q);
        }
    }
    (RemOut::Pos(r as u64), q)
}

pub fn rem_to_f80(sign: bool, m: u64, bexp: i32) -> F80 {
    if m == 0 {
        return F80::zero(sign);
    }
    let mut fl = 0;
    // value = m * 2^(bexp - 63)
    f80::round_pack(sign, bexp, (m as u128) << 64, false, Env::EXT, &mut fl)
}

/// e^y - 1 with a Taylor series (|y| <= ~0.7).
fn expm1_series(y: Big) -> Big {
    let mut sum = Big::ZERO;
    let mut term = y;
    let mut k = 1u64;
    for _ in 0..60 {
        sum = sum.add(term);
        k += 1;
        term = term.mul(y).div(Big::from_u64(k));
        if term.is_zero() || term.e < sum.e - 130 {
            break;
        }
    }
    sum
}

/// sin and cos of x (any magnitude up to 2^63) with reduction by pi/2.
pub fn sincos(x: Big) -> (Big, Big) {
    let half_pi = BIG_PI.ldexp(-1);
    // k = round(x / (pi/2))
    let qf = x.div(half_pi);
    let k: i128 = if qf.e < -2 {
        0
    } else if qf.e > 126 {
        0
    } else {
        // round to nearest
        let sh = (127 - qf.e) as u32;
        let ip = qf.m.checked_shr(sh).unwrap_or(0);
        let frac_half = if sh > 0 { qf.m.checked_shr(sh - 1).unwrap_or(0) & 1 } else { 0 };
        let v = (ip + frac_half) as i128;
        if qf.sign { -v } else { v }
    };
    let r = if k == 0 {
        x
    } else {
        let kb = Big { sign: k < 0, ..Big::from_u64(k.unsigned_abs() as u64) };
        x.sub(kb.mul(half_pi))
    };
    let r2 = r.mul(r);
    // sin series
    let mut s = Big::ZERO;
    let mut t = r;
    let mut n = 1u64;
    for _ in 0..40 {
        s = s.add(t);
        t = t.mul(r2).div(Big::from_u64((n + 1) * (n + 2))).neg();
        n += 2;
        if t.is_zero() || t.e < s.e - 130 {
            break;
        }
    }
    let mut c = Big::ZERO;
    let mut t = Big::from_u64(1);
    let mut n = 0u64;
    for _ in 0..40 {
        c = c.add(t);
        t = t.mul(r2).div(Big::from_u64((n + 1) * (n + 2))).neg();
        n += 2;
        if t.is_zero() || t.e < c.e - 130 {
            break;
        }
    }
    match k.rem_euclid(4) {
        0 => (s, c),
        1 => (c, s.neg()),
        2 => (s.neg(), c.neg()),
        _ => (c.neg(), s),
    }
}

/// atan(t) for t >= 0.
pub fn atan_big(t: Big) -> Big {
    let one = Big::from_u64(1);
    // atan(t) = pi/2 - atan(1/t) for t > 1
    if t.cmp_abs(&one) == std::cmp::Ordering::Greater {
        return BIG_PI.ldexp(-1).sub(atan_big(one.div(t)));
    }
    // t in [0,1]; reduce around 1: atan(t) = pi/4 + atan((t-1)/(t+1)) for t > 0.4142
    let tan_pi8 = Big { sign: false, e: -2, m: 0xd413cccfe779921165f626cdd52afa7c };
    if t.cmp_abs(&tan_pi8) == std::cmp::Ordering::Greater {
        let u = t.sub(one).div(t.add(one));
        return BIG_PI.ldexp(-2).add(atan_series(u));
    }
    atan_series(t)
}

fn atan_series(t: Big) -> Big {
    let t2 = t.mul(t);
    let mut s = Big::ZERO;
    let mut p = t;
    let mut n = 1u64;
    for _ in 0..80 {
        let term = p.div(Big::from_u64(n));
        s = s.add(term);
        p = p.mul(t2).neg();
        n += 2;
        if p.is_zero() || p.e < s.e - 130 {
            break;
        }
    }
    s
}

/// ln(m) for m in [1/2, 2] via 2*atanh((m-1)/(m+1)).
fn ln_big(m: Big) -> Big {
    let one = Big::from_u64(1);
    let z = m.sub(one).div(m.add(one));
    atanh2(z)
}

fn atanh2(z: Big) -> Big {
    let z2 = z.mul(z);
    let mut s = Big::ZERO;
    let mut p = z;
    let mut n = 1u64;
    for _ in 0..200 {
        let term = p.div(Big::from_u64(n));
        s = s.add(term);
        p = p.mul(z2);
        n += 2;
        if p.is_zero() || p.e < s.e - 130 {
            break;
        }
    }
    s.ldexp(1)
}

fn one() -> Big {
    Big::from_u64(1)
}

/// |x| >= 2^k
fn at_least(x: Big, k: i32) -> bool {
    !x.is_zero() && x.e >= k
}

fn from_i32(v: i32) -> Big {
    Big { sign: v < 0, ..Big::from_u64(v.unsigned_abs() as u64) }
}

/// Nearest integer of a value well inside the i32 range.
fn nearest(x: Big) -> i32 {
    if x.is_zero() || x.e < -1 {
        return 0;
    }
    let v = if x.e < 0 { 1 } else { ((x.m >> (126 - x.e)) as i64 + 1) >> 1 } as i32;
    if x.sign { -v } else { v }
}

/// e^x; results outside the extended range are clipped far outside it.
pub fn exp(x: Big) -> Big {
    if at_least(x, 15) {
        return Big { sign: false, e: if x.sign { -40000 } else { 40000 }, m: 1 << 127 };
    }
    let k = nearest(x.mul(BIG_LOG2E));
    let r = x.sub(from_i32(k).mul(BIG_LN2));
    expm1_series(r).add(one()).ldexp(k)
}

pub fn expm1(x: Big) -> Big {
    if at_least(x, -1) { exp(x).sub(one()) } else { expm1_series(x) }
}

/// Natural logarithm of x > 0.
pub fn ln(x: Big) -> Big {
    let sqrt2 = Big { sign: false, e: 0, m: 0xb504f333f9de6484597d89b3754abe9f };
    let mut e = x.e;
    let mut m = Big { sign: false, e: 0, m: x.m };
    if m.cmp_abs(&sqrt2) == Ordering::Greater {
        m = m.ldexp(-1);
        e += 1;
    }
    from_i32(e).mul(BIG_LN2).add(ln_big(m))
}

/// ln(1 + x) for x > -1.
pub fn ln1p(x: Big) -> Big {
    if at_least(x, -3) { ln(x.add(one())) } else { atanh2(x.div(Big::from_u64(2).add(x))) }
}

pub fn sqrt(x: Big) -> Big {
    if x.is_zero() {
        return x;
    }
    // Scale to [1, 4), take the 64-bit root and refine it once by Newton.
    let half = x.e.div_euclid(2);
    let y = x.ldexp(-2 * half);
    let mut fl = 0;
    let r = Big::from_f80(f80::sqrt(y.to_f80(Env::EXT, &mut fl), Env::EXT, &mut fl));
    r.add(y.div(r)).ldexp(half - 1)
}

pub fn sinh(x: Big) -> Big {
    let e = expm1(x);
    e.add(e.div(e.add(one()))).ldexp(-1)
}

pub fn cosh(x: Big) -> Big {
    let e = exp(x);
    e.add(one().div(e)).ldexp(-1)
}

pub fn tanh(x: Big) -> Big {
    if at_least(x, 7) {
        return Big { sign: x.sign, ..one() };
    }
    let e = expm1(x.ldexp(1));
    e.div(e.add(Big::from_u64(2)))
}

pub fn atan(x: Big) -> Big {
    let r = atan_big(Big { sign: false, ..x });
    if x.sign { r.neg() } else { r }
}

/// asin for |x| < 1.
pub fn asin(x: Big) -> Big {
    atan(x.div(sqrt(one().sub(x).mul(one().add(x)))))
}

/// acos for |x| < 1.
pub fn acos(x: Big) -> Big {
    atan(sqrt(one().sub(x).div(one().add(x)))).ldexp(1)
}

/// atanh for |x| < 1.
pub fn atanh(x: Big) -> Big {
    if at_least(x, -3) {
        ln(one().add(x).div(one().sub(x))).ldexp(-1)
    } else {
        atanh2(x).ldexp(-1)
    }
}

pub fn ln10() -> Big {
    BIG_LN10
}

/// 10^n
pub fn pow10(n: i32) -> Big {
    let mut r = one();
    let mut b = Big::from_u64(10);
    let mut k = n.unsigned_abs();
    while k != 0 {
        if k & 1 != 0 {
            r = r.mul(b);
        }
        b = b.mul(b);
        k >>= 1;
    }
    if n < 0 { one().div(r) } else { r }
}
