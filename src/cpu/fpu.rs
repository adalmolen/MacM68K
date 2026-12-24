//! Motorola 68882 floating point coprocessor.

use super::exec::sext;
use super::f80::{self, Big, Class, Env, F80};
use super::fpmath as fm;
use super::*;

/// The NaN the coprocessor produces itself.
const NAN: F80 = F80 { sign: false, exp: 0x7FFF, man: !0 };

// FPSR exception bits
const BSUN: u32 = 0x8000;
const SNAN: u32 = 0x4000;
const OPERR: u32 = 0x2000;
const OVFL: u32 = 0x1000;
const UNFL: u32 = 0x0800;
const DZ: u32 = 0x0400;
const INEX2: u32 = 0x0200;
const INEX1: u32 = 0x0100;

const CC_N: u32 = 1 << 27;
const CC_Z: u32 = 1 << 26;
const CC_I: u32 = 1 << 25;
const CC_NAN: u32 = 1 << 24;

pub struct Fpu {
    pub fp: [F80; 8],
    pub cr: u32,
    pub sr: u32,
    pub iar: u32,
    /// Nothing executed since reset: FSAVE writes a null frame.
    null: bool,
}

impl Default for Fpu {
    fn default() -> Self {
        Self::new()
    }
}

impl Fpu {
    pub fn new() -> Self {
        Fpu { fp: [NAN; 8], cr: 0, sr: 0, iar: 0, null: true }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    fn rc(&self) -> u8 {
        [0, 3, 1, 2][(self.cr >> 4 & 3) as usize]
    }

    fn env(&self) -> Env {
        Env {
            rc: self.rc(),
            prec: match self.cr >> 6 & 3 {
                1 => 24,
                2 => 53,
                _ => 64,
            },
        }
    }

    fn set_cc(&mut self, v: F80) {
        self.sr &= 0x00FF_FFFF;
        if v.sign {
            self.sr |= CC_N;
        }
        if v.is_nan() {
            self.sr |= CC_NAN;
        } else if v.exp == 0x7FFF {
            self.sr |= CC_I;
        } else if v.man == 0 {
            self.sr |= CC_Z;
        }
    }

    /// Record the exceptions of one instruction, also in the accrued byte.
    fn raise(&mut self, exc: u32) {
        self.sr |= exc;
        if exc & (BSUN | SNAN | OPERR) != 0 {
            self.sr |= 0x80;
        }
        if exc & OVFL != 0 {
            self.sr |= 0x40;
        }
        if exc & UNFL != 0 && exc & INEX2 != 0 {
            self.sr |= 0x20;
        }
        if exc & DZ != 0 {
            self.sr |= 0x10;
        }
        if exc & (INEX1 | INEX2 | OVFL) != 0 {
            self.sr |= 0x08;
        }
    }

    fn cond(&self, c: u16) -> bool {
        let n = self.sr & CC_N != 0;
        let z = self.sr & CC_Z != 0;
        let u = self.sr & CC_NAN != 0;
        match c & 15 {
            0 => false,
            1 => z,
            2 => !(u || z || n),
            3 => z || !(u || n),
            4 => n && !(u || z),
            5 => z || n && !u,
            6 => !(u || z),
            7 => !u,
            8 => u,
            9 => u || z,
            10 => u || !(n || z),
            11 => u || z || !n,
            12 => u || n && !z,
            13 => u || z || n,
            14 => !z,
            _ => true,
        }
    }
}

fn exc_from(fl: u16) -> u32 {
    let mut e = 0;
    if fl & f80::IE != 0 {
        e |= OPERR;
    }
    if fl & f80::ZE != 0 {
        e |= DZ;
    }
    if fl & f80::OE != 0 {
        e |= OVFL;
    }
    if fl & f80::UE != 0 {
        e |= UNFL;
    }
    if fl & f80::PE != 0 {
        e |= INEX2;
    }
    e
}

/// Extended operand from memory; the coprocessor accepts unnormalised values.
fn from_ext(hi: u32, man: u64) -> F80 {
    let sign = hi >> 31 != 0;
    let exp = (hi >> 16) as u16 & 0x7FFF;
    if exp == 0x7FFF {
        return F80 { sign, exp, man: man | 1 << 63 };
    }
    if exp == 0 || man >> 63 != 0 {
        return F80 { sign, exp, man };
    }
    if man == 0 {
        return F80::zero(sign);
    }
    let lz = man.leading_zeros();
    if (lz as u16) < exp {
        F80 { sign, exp: exp - lz as u16, man: man << lz }
    } else {
        F80 { sign, exp: 0, man: man << (exp - 1) }
    }
}

fn is_inf(v: F80) -> bool {
    v.class() == Class::Inf
}

fn constant(n: u16) -> Big {
    match n {
        0x00 => fm::BIG_PI,
        0x0B => fm::BIG_LN2.div(fm::ln10()),
        0x0C => fm::exp(Big::from_u64(1)),
        0x0D => fm::BIG_LOG2E,
        0x0E => Big::from_u64(1).div(fm::ln10()),
        0x30 => fm::BIG_LN2,
        0x31 => fm::ln10(),
        0x32 => Big::from_u64(1),
        0x33..=0x3F => fm::pow10(1 << (n - 0x33)),
        _ => Big::ZERO,
    }
}

/// Round an exactly known value; the plain integers must stay exact.
fn finish(v: Big, env: Env, fl: &mut u16) -> F80 {
    f80::round_pack(v.sign, v.e, v.m, false, env, fl)
}

impl<B: Bus> Cpu<B> {
    // ---- operands --------------------------------------------------------

    fn f_mem_read(&mut self, a: u32, fmt: u16, exc: &mut u32) -> R<F80> {
        let mut fl = 0;
        let v = match fmt {
            0 => F80::from_i64(self.read(a, 4)? as i32 as i64),
            1 => self.f_single(a, &mut fl)?,
            2 => {
                let hi = self.read(a, 4)?;
                let m = self.f_read64(a.wrapping_add(4))?;
                from_ext(hi, m)
            }
            3 => {
                let hi = self.read(a, 4)?;
                let m = self.f_read64(a.wrapping_add(4))?;
                let mut f = 0;
                let v = from_packed(hi, m, self.fpu.env(), &mut f);
                if f & f80::PE != 0 {
                    *exc |= INEX1;
                }
                v
            }
            4 => F80::from_i64(self.read(a, 2)? as i16 as i64),
            5 => {
                let b = self.f_read64(a)?;
                from_double(b, &mut fl)
            }
            _ => F80::from_i64(self.read(a, 1)? as i8 as i64),
        };
        if fl & f80::IE != 0 {
            *exc |= SNAN;
        }
        Ok(v)
    }

    fn f_single(&mut self, a: u32, fl: &mut u16) -> R<F80> {
        Ok(from_single(self.read(a, 4)?, fl))
    }

    fn f_read64(&mut self, a: u32) -> R<u64> {
        Ok((self.read(a, 4)? as u64) << 32 | self.read(a.wrapping_add(4), 4)? as u64)
    }

    fn f_write64(&mut self, a: u32, v: u64) -> R<()> {
        self.write(a, 4, (v >> 32) as u32)?;
        self.write(a.wrapping_add(4), 4, v as u32)
    }

    fn f_write_ext(&mut self, a: u32, v: F80) -> R<()> {
        self.write(a, 4, (v.sign as u32) << 31 | (v.exp as u32) << 16)?;
        self.f_write64(a.wrapping_add(4), v.man)
    }

    /// Source operand from Dn, memory or the instruction stream.
    fn f_source(&mut self, op: u16, fmt: u16, exc: &mut u32) -> R<F80> {
        let len = [4u8, 4, 12, 12, 2, 8, 1][fmt as usize];
        let (mode, reg) = ((op >> 3 & 7) as u8, (op & 7) as u8);
        match mode {
            0 => {
                let d = self.d[reg as usize];
                let mut fl = 0;
                let v = match fmt {
                    0 => F80::from_i64(d as i32 as i64),
                    1 => from_single(d, &mut fl),
                    4 => F80::from_i64(d as i16 as i64),
                    6 => F80::from_i64(d as i8 as i64),
                    _ => return Err(LINE_F),
                };
                if fl & f80::IE != 0 {
                    *exc |= SNAN;
                }
                Ok(v)
            }
            1 => Err(LINE_F),
            7 if reg == 4 => {
                let a = self.pc.wrapping_add((len == 1) as u32);
                self.pc = self.pc.wrapping_add((len as u32 + 1) & !1);
                self.f_mem_read(a, fmt, exc)
            }
            _ => {
                let a = self.ea(mode, reg, len)?;
                self.f_mem_read(a, fmt, exc)
            }
        }
    }

    // ---- instructions ----------------------------------------------------

    pub(super) fn fpu_op(&mut self, op: u16) -> R<()> {
        match op >> 6 & 7 {
            0 => {
                let ext = self.fetch()?;
                self.fpu.null = false;
                match ext >> 13 {
                    0 | 2 => self.f_arith(op, ext),
                    3 => self.f_store(op, ext),
                    4 | 5 => self.f_control(op, ext),
                    6 | 7 => self.f_movem(op, ext),
                    _ => Err(LINE_F),
                }
            }
            1 => self.f_scc(op),
            k @ (2 | 3) => {
                let at = self.pc;
                let d = if k == 2 { sext(self.fetch()? as u32, 2) } else { self.fetch32()? };
                if self.f_cond(op)? {
                    self.jump(at.wrapping_add(d));
                }
                Ok(())
            }
            4 => self.f_save(op),
            5 => self.f_restore(op),
            _ => Err(LINE_F),
        }
    }

    fn f_cond(&mut self, c: u16) -> R<bool> {
        if c & 0x20 != 0 {
            return Err(LINE_F);
        }
        if c & 0x10 != 0 && self.fpu.sr & CC_NAN != 0 {
            self.fpu.raise(BSUN);
            if self.fpu.cr & BSUN != 0 {
                return Err(Exc::Fault(48));
            }
        }
        Ok(self.fpu.cond(c))
    }

    fn f_scc(&mut self, op: u16) -> R<()> {
        let c = self.fetch()?;
        let (mode, reg) = (op >> 3 & 7, (op & 7) as usize);
        if mode == 1 {
            let at = self.pc;
            let d = sext(self.fetch()? as u32, 2);
            if !self.f_cond(c)? {
                let n = (self.d[reg] as u16).wrapping_sub(1);
                self.d[reg] = self.d[reg] & 0xFFFF_0000 | n as u32;
                if n != 0xFFFF {
                    self.jump(at.wrapping_add(d));
                }
            }
            return Ok(());
        }
        if mode == 7 && reg >= 2 {
            if reg > 4 {
                return Err(LINE_F);
            }
            self.pc = self.pc.wrapping_add([2, 4, 0][reg - 2]);
            return if self.f_cond(c)? { Err(Exc::Trap2(7)) } else { Ok(()) };
        }
        let v = if self.f_cond(c)? { 0xFF } else { 0 };
        if mode == 0 {
            self.d[reg] = self.d[reg] & !0xFF | v;
            return Ok(());
        }
        let a = self.ea(mode as u8, reg as u8, 1)?;
        self.write(a, 1, v)
    }

    fn f_arith(&mut self, op: u16, ext: u16) -> R<()> {
        let dst = (ext >> 7 & 7) as usize;
        let fmt = ext >> 10 & 7;
        self.fpu.iar = self.ipc;
        let mut exc = 0;
        self.cycles += 30;
        if ext & 0x4000 != 0 && fmt == 7 {
            // FMOVECR
            let mut fl = 0;
            let c = constant(ext & 0x7F);
            let env = self.fpu.env();
            let v = if ext & 0x7F < 0x32 { c.to_f80(env, &mut fl) } else { finish(c, env, &mut fl) };
            self.fpu.sr &= !0xFF00;
            self.fpu.fp[dst] = v;
            self.fpu.set_cc(v);
            self.fpu.raise(exc_from(fl));
            return Ok(());
        }
        let s = if ext & 0x4000 != 0 { self.f_source(op, fmt, &mut exc)? } else { self.fpu.fp[fmt as usize] };
        self.fpu.sr &= !0xFF00;
        let d = self.fpu.fp[dst];
        if s.class() == Class::SNan {
            exc |= SNAN;
        }
        let code = ext & 0x7F;
        let dyadic = matches!(code, 0x20..=0x2F | 0x38);
        if dyadic && d.class() == Class::SNan {
            exc |= SNAN;
        }
        let env = self.fpu.env();
        let mut fl = 0;
        if code & 0x78 == 0x30 {
            // FSINCOS
            self.cycles += 400;
            let c = self.f_unary(0x1D, s, env, &mut fl)?;
            let v = self.f_unary(0x0E, s, env, &mut fl)?;
            self.fpu.fp[(code & 7) as usize] = c;
            self.fpu.fp[dst] = v;
            self.fpu.set_cc(v);
        } else if code == 0x38 {
            // FCMP
            let v = if s.is_nan() || d.is_nan() {
                NAN
            } else {
                match f80::cmp(d, s) {
                    0 => F80::zero(d.sign),
                    c => F80 { sign: c < 0, ..F80::ONE },
                }
            };
            self.fpu.set_cc(v);
        } else if code == 0x3A {
            self.fpu.set_cc(s);
        } else {
            let v = if dyadic {
                if d.is_nan() {
                    d.quiet()
                } else if s.is_nan() {
                    s.quiet()
                } else {
                    self.f_binary(code, d, s, env, &mut fl)?
                }
            } else if s.is_nan() {
                s.quiet()
            } else {
                self.f_unary(code, s, env, &mut fl)?
            };
            self.fpu.fp[dst] = v;
            self.fpu.set_cc(v);
        }
        self.fpu.raise(exc | exc_from(fl));
        self.f_trap()
    }

    /// Take a trap when an enabled exception occurred.
    fn f_trap(&mut self) -> R<()> {
        let e = self.fpu.sr & self.fpu.cr & 0x7F00;
        if e == 0 {
            return Ok(());
        }
        Err(Exc::Trap(match e {
            _ if e & SNAN != 0 => 54,
            _ if e & OPERR != 0 => 52,
            _ if e & OVFL != 0 => 53,
            _ if e & UNFL != 0 => 51,
            _ if e & DZ != 0 => 50,
            _ => 49,
        }))
    }

    /// Dyadic operation `d op s` on operands that are not NaN.
    fn f_binary(&mut self, code: u16, d: F80, s: F80, env: Env, fl: &mut u16) -> R<F80> {
        let sign = d.sign != s.sign;
        let (di, si) = (is_inf(d), is_inf(s));
        let sgl = Env { prec: 24, ..env };
        let mut invalid = || {
            *fl |= f80::IE;
            Ok(NAN)
        };
        match code {
            0x20 | 0x24 => {
                if di && si || d.is_zero() && s.is_zero() {
                    return invalid();
                }
                if di {
                    return Ok(F80::inf(sign));
                }
                if si || d.is_zero() {
                    return Ok(F80::zero(sign));
                }
                if s.is_zero() {
                    *fl |= f80::ZE;
                    return Ok(F80::inf(sign));
                }
                self.cycles += 40;
                Ok(f80::div(d, s, if code == 0x24 { sgl } else { env }, fl))
            }
            0x23 | 0x27 => {
                if di && s.is_zero() || si && d.is_zero() {
                    return invalid();
                }
                if di || si {
                    return Ok(F80::inf(sign));
                }
                if d.is_zero() || s.is_zero() {
                    return Ok(F80::zero(sign));
                }
                self.cycles += 20;
                Ok(f80::mul(d, s, if code == 0x27 { sgl } else { env }, fl))
            }
            0x22 | 0x28 => {
                let s = if code == 0x28 { s.neg() } else { s };
                if di && si && d.sign != s.sign {
                    return invalid();
                }
                if di {
                    return Ok(d);
                }
                if si {
                    return Ok(s);
                }
                Ok(f80::add(d, s, env, fl))
            }
            0x21 | 0x25 => {
                // FMOD, FREM: d - s * int(d / s)
                self.fpu.sr &= !0x00FF_0000;
                if di || s.is_zero() {
                    return invalid();
                }
                if si || d.is_zero() {
                    return Ok(d);
                }
                self.cycles += 50;
                let (a, b) = (d.unpack(), s.unpack());
                let ieee = code == 0x25;
                let diff = a.exp - b.exp;
                let (r, q) = if diff < -1 || diff < 0 && !ieee {
                    (d, 0)
                } else if diff < 0 {
                    // Quotient 0 or 1: compare 2|d| with |s|.
                    if a.man > b.man {
                        let r = ((b.man as u128) << 1) - a.man as u128;
                        let e = a.exp;
                        (small(!d.sign, r, e), 1)
                    } else {
                        (d, 0)
                    }
                } else {
                    let (r, q) = fm::rem_core(a.man, b.man, diff as u32, ieee);
                    match r {
                        fm::RemOut::Pos(m) => (fm::rem_to_f80(d.sign, m, b.exp), q),
                        fm::RemOut::Neg(m) => (fm::rem_to_f80(!d.sign, m, b.exp), q),
                    }
                };
                self.fpu.sr |= ((q as u32 & 0x7F) | (sign as u32) << 7) << 16;
                Ok(r)
            }
            0x26 => {
                // FSCALE
                if si {
                    return invalid();
                }
                if di || d.is_zero() || s.is_zero() {
                    return Ok(d);
                }
                let mut f = 0;
                let n = f80::to_int128(s, 3, &mut f).clamp(-100_000, 100_000) as i32;
                let u = d.unpack();
                Ok(f80::round_pack(u.sign, u.exp + n, (u.man as u128) << 64, false, env, fl))
            }
            _ => Err(LINE_F),
        }
    }

    /// Monadic operation on an operand that is not NaN.
    fn f_unary(&mut self, code: u16, s: F80, env: Env, fl: &mut u16) -> R<F80> {
        let zero = s.is_zero();
        let inf = is_inf(s);
        let one = F80::ONE;
        let invalid = |fl: &mut u16| {
            *fl |= f80::IE;
            Ok(NAN)
        };
        // Simple operations first.
        match code {
            0x00 | 0x18 | 0x1A => {
                let v = match code {
                    0x18 => s.abs(),
                    0x1A => s.neg(),
                    _ => s,
                };
                if zero || inf || env.prec == 64 {
                    return Ok(v);
                }
                let u = v.unpack();
                return Ok(f80::round_pack(u.sign, u.exp, (u.man as u128) << 64, false, env, fl));
            }
            0x01 => return Ok(f80::round_int(s, env.rc, fl)),
            0x03 => return Ok(f80::round_int(s, 3, fl)),
            0x04 => {
                if zero || inf && !s.sign {
                    return Ok(s);
                }
                if s.sign {
                    return invalid(fl);
                }
                self.cycles += 80;
                return Ok(f80::sqrt(s, env, fl));
            }
            0x1E | 0x1F => {
                if inf {
                    return invalid(fl);
                }
                if zero {
                    return Ok(s);
                }
                let u = s.unpack();
                return Ok(if code == 0x1E {
                    F80::from_i64(u.exp as i64)
                } else {
                    F80 { sign: s.sign, exp: 0x3FFF, man: u.man }
                });
            }
            _ => {}
        }
        self.cycles += 400;
        let x = Big::from_f80(s);
        let half_pi = fm::BIG_PI.ldexp(-1);
        // Compare |s| with 1.
        let unit = f80::cmp(s.abs(), one);
        let r = match code {
            // Odd functions that keep a zero
            0x02 | 0x06 | 0x08 | 0x09 | 0x0A | 0x0C | 0x0D | 0x0E | 0x0F if zero => return Ok(s),
            0x02 if inf => return Ok(s),
            0x02 => fm::sinh(x),
            0x19 if inf => return Ok(F80::INF),
            0x19 if zero => return Ok(one),
            0x19 => fm::cosh(x),
            0x09 if inf => return Ok(F80 { sign: s.sign, ..one }),
            0x09 => fm::tanh(x),
            0x06 => {
                if s.sign && unit == 0 {
                    *fl |= f80::ZE;
                    return Ok(F80::inf(true));
                }
                if s.sign && unit > 0 {
                    return invalid(fl);
                }
                if inf {
                    return Ok(s);
                }
                fm::ln1p(x)
            }
            0x08 if inf => return Ok(if s.sign { one.neg() } else { s }),
            0x08 => fm::expm1(x),
            0x0A if inf => Big { sign: s.sign, ..half_pi },
            0x0A => fm::atan(x),
            0x0C | 0x1C if unit > 0 => return invalid(fl),
            0x0C if unit == 0 => Big { sign: s.sign, ..half_pi },
            0x0C => fm::asin(x),
            0x1C if unit == 0 => {
                if !s.sign {
                    return Ok(F80::ZERO);
                }
                fm::BIG_PI
            }
            0x1C if zero => half_pi,
            0x1C => fm::acos(x),
            0x0D if unit > 0 => return invalid(fl),
            0x0D if unit == 0 => {
                *fl |= f80::ZE;
                return Ok(F80::inf(s.sign));
            }
            0x0D => fm::atanh(x),
            0x0E | 0x0F | 0x1D if inf => return invalid(fl),
            0x1D if zero => return Ok(one),
            0x0E | 0x0F | 0x1D => {
                // Arguments beyond 2^63 have no meaningful fraction left.
                let x = if x.e > 62 { Big::ZERO } else { x };
                let (sin, cos) = fm::sincos(x);
                match code {
                    0x0E => sin,
                    0x1D => cos,
                    _ => sin.div(cos),
                }
            }
            0x10..=0x12 => {
                if inf {
                    return Ok(if s.sign { F80::ZERO } else { s });
                }
                if zero {
                    return Ok(one);
                }
                let k = match code {
                    0x10 => x,
                    0x11 => {
                        // Exact powers of two stay exact.
                        let mut f = 0;
                        let n = f80::to_int128(s, 3, &mut f).clamp(-40000, 40000) as i32;
                        if f80::cmp(F80::from_i64(n as i64), s) == 0 {
                            return Ok(f80::round_pack(false, n, 1 << 127, false, env, fl));
                        }
                        x.mul(fm::BIG_LN2)
                    }
                    _ => {
                        if !s.sign && unit >= 0 && s.exp < 0x3FFF + 5 && f80::cmp(f80::round_int(s, 3, &mut 0), s) == 0 {
                            let n = f80::to_int128(s, 3, &mut 0) as i32;
                            if n <= 27 {
                                return Ok(finish(fm::pow10(n), env, fl));
                            }
                        }
                        x.mul(fm::ln10())
                    }
                };
                fm::exp(k)
            }
            0x14..=0x16 => {
                if zero {
                    *fl |= f80::ZE;
                    return Ok(F80::inf(true));
                }
                if s.sign {
                    return invalid(fl);
                }
                if inf {
                    return Ok(s);
                }
                if unit == 0 {
                    return Ok(F80::ZERO);
                }
                match code {
                    0x14 => fm::ln(x),
                    0x15 => fm::ln(x).div(fm::ln10()),
                    _ => {
                        if s.man == 1 << 63 {
                            return Ok(F80::from_i64(s.unpack().exp as i64));
                        }
                        fm::ln(x).mul(fm::BIG_LOG2E)
                    }
                }
            }
            _ => return Err(LINE_F),
        };
        Ok(r.to_f80(env, fl))
    }

    /// FMOVE FPn to memory or a data register.
    fn f_store(&mut self, op: u16, ext: u16) -> R<()> {
        let v = self.fpu.fp[(ext >> 7 & 7) as usize];
        let fmt = ext >> 10 & 7;
        let len = [4u8, 4, 12, 12, 2, 8, 1, 12][fmt as usize];
        let (mode, reg) = ((op >> 3 & 7) as u8, (op & 7) as u8);
        if mode == 1 || mode == 7 && reg > 1 || mode == 0 && len > 4 {
            return Err(LINE_F);
        }
        self.fpu.iar = self.ipc;
        self.cycles += 40;
        let rc = self.fpu.rc();
        let mut fl = 0;
        let mut exc = 0;
        if v.class() == Class::SNan && fmt != 2 {
            exc |= SNAN;
        }
        let a = if mode == 0 { 0 } else { self.ea(mode, reg, len)? };
        match fmt {
            2 => self.f_write_ext(a, v)?,
            3 | 7 => {
                let k = if fmt == 7 { self.d[(ext >> 4 & 7) as usize] as u16 } else { ext };
                let k = ((k & 0x7F) << 9) as i16 >> 9;
                let (hi, m) = to_packed(v, k as i32, rc, &mut exc);
                self.write(a, 4, hi)?;
                self.f_write64(a.wrapping_add(4), m)?;
            }
            5 => {
                let b = f80::to_float_bits(v, rc, true, &mut fl);
                self.f_write64(a, b)?;
            }
            _ => {
                let bits = if fmt == 1 {
                    f80::to_float_bits(v, rc, false, &mut fl) as u32
                } else {
                    let (lo, hi) = match len {
                        4 => (i32::MIN as i128, i32::MAX as i128),
                        2 => (i16::MIN as i128, i16::MAX as i128),
                        _ => (i8::MIN as i128, i8::MAX as i128),
                    };
                    if v.is_nan() {
                        exc |= OPERR;
                        (v.man >> 32 >> (32 - 8 * len as u32)) as u32
                    } else {
                        let n = if is_inf(v) {
                            if v.sign { i128::MIN } else { i128::MAX }
                        } else {
                            f80::to_int128(v, rc, &mut fl)
                        };
                        if n < lo || n > hi {
                            exc |= OPERR;
                            fl = 0;
                        }
                        n.clamp(lo, hi) as u32
                    }
                };
                if mode == 0 {
                    let m = if len == 4 { !0 } else { (1u32 << (8 * len)) - 1 };
                    let r = &mut self.d[reg as usize];
                    *r = *r & !m | bits & m;
                } else {
                    let m = if len == 4 { !0 } else { (1u32 << (8 * len)) - 1 };
                    self.write(a, len, bits & m)?;
                }
            }
        }
        self.fpu.sr &= !0xFF00;
        self.fpu.raise(exc | exc_from(fl & !f80::IE));
        self.f_trap()
    }

    fn f_control(&mut self, op: u16, ext: u16) -> R<()> {
        let sel = ext >> 10 & 7;
        let store = ext & 0x2000 != 0;
        let n = sel.count_ones();
        let (mode, reg) = ((op >> 3 & 7) as u8, (op & 7) as u8);
        if n == 0 {
            return Err(LINE_F);
        }
        let get = |c: &Self, i: u16| match i {
            4 => c.fpu.cr,
            2 => c.fpu.sr,
            _ => c.fpu.iar,
        };
        let set = |c: &mut Self, i: u16, v: u32| match i {
            4 => c.fpu.cr = v & 0xFFF0,
            2 => c.fpu.sr = v & 0x0FFF_FFF8,
            _ => c.fpu.iar = v,
        };
        if mode < 2 {
            if n != 1 || mode == 1 && sel != 1 {
                return Err(LINE_F);
            }
            let r = reg as usize;
            if store {
                let v = get(self, sel);
                *(if mode == 0 { &mut self.d[r] } else { &mut self.a[r] }) = v;
            } else {
                let v = if mode == 0 { self.d[r] } else { self.a[r] };
                set(self, sel, v);
            }
            return Ok(());
        }
        let mut a = if mode == 7 && reg == 4 {
            if store {
                return Err(LINE_F);
            }
            let a = self.pc;
            self.pc = a.wrapping_add(4 * n);
            a
        } else {
            self.ea(mode, reg, 4 * n as u8)?
        };
        for i in [4, 2, 1] {
            if sel & i != 0 {
                if store {
                    self.write(a, 4, get(self, i))?;
                } else {
                    let v = self.read(a, 4)?;
                    set(self, i, v);
                }
                a = a.wrapping_add(4);
            }
        }
        Ok(())
    }

    fn f_movem(&mut self, op: u16, ext: u16) -> R<()> {
        let store = ext & 0x2000 != 0;
        let (mode, reg) = ((op >> 3 & 7) as u8, (op & 7) as u8);
        let list = if ext & 0x800 != 0 { self.d[(ext >> 4 & 7) as usize] } else { ext as u32 } as u8;
        let predec = ext & 0x1000 == 0;
        // Bit i of `regs` stands for FPi.
        let regs = if predec { list } else { list.reverse_bits() };
        let bytes = regs.count_ones() * 12;
        if mode < 2 || predec != (mode == 4) || mode == 3 && store || mode == 7 && reg > if store { 1 } else { 3 } {
            return Err(LINE_F);
        }
        let mut a = match mode {
            3 => self.a[reg as usize],
            4 => self.a[reg as usize].wrapping_sub(bytes),
            _ => self.ea(mode, reg, 12)?,
        };
        let start = a;
        for i in 0..8 {
            if regs >> i & 1 != 0 {
                if store {
                    self.f_write_ext(a, self.fpu.fp[i])?;
                } else {
                    let hi = self.read(a, 4)?;
                    let m = self.f_read64(a.wrapping_add(4))?;
                    self.fpu.fp[i] = from_ext(hi, m);
                }
                a = a.wrapping_add(12);
            }
        }
        match mode {
            3 => self.a[reg as usize] = a,
            4 => self.a[reg as usize] = start,
            _ => {}
        }
        Ok(())
    }

    fn f_save(&mut self, op: u16) -> R<()> {
        if !self.s {
            return Err(PRIVILEGE);
        }
        let (mode, reg) = ((op >> 3 & 7) as u8, (op & 7) as u8);
        if mode < 2 || mode == 3 || mode == 7 && reg > 1 {
            return Err(LINE_F);
        }
        let len = if self.fpu.null { 4 } else { 0x3C };
        let a = self.ea(mode, reg, len)?;
        if self.fpu.null {
            return self.write(a, 4, 0);
        }
        // Idle state frame of a 68882.
        self.write(a, 4, 0x1F38_0000)?;
        for i in 1..14 {
            self.write(a.wrapping_add(4 * i), 4, 0)?;
        }
        self.write(a.wrapping_add(0x38), 4, 0x7000_0000)
    }

    fn f_restore(&mut self, op: u16) -> R<()> {
        if !self.s {
            return Err(PRIVILEGE);
        }
        let (mode, reg) = ((op >> 3 & 7) as u8, (op & 7) as u8);
        if mode < 2 || mode == 4 || mode == 7 && reg > 3 {
            return Err(LINE_F);
        }
        let a = if mode == 3 { self.a[reg as usize] } else { self.ea(mode, reg, 4)? };
        let v = self.read(a, 4)?;
        let len = if v >> 24 == 0 {
            self.fpu.reset();
            4
        } else {
            let n = v >> 16 & 0xFF;
            if v >> 24 != 0x1F || !matches!(n, 0x38 | 0xD4) {
                return Err(Exc::Fault(14));
            }
            self.fpu.null = false;
            n + 4
        };
        if mode == 3 {
            self.a[reg as usize] = a.wrapping_add(len);
        }
        Ok(())
    }
}

/// value = m * 2^(e - 63)
fn small(sign: bool, m: u128, e: i32) -> F80 {
    f80::round_pack(sign, e + 64, m, false, Env::EXT, &mut 0)
}

/// Single and double NaNs keep their signalling state on the way in; the
/// shared conversion only reports it.
fn from_single(b: u32, fl: &mut u16) -> F80 {
    if b & 0x7FFF_FFFF == 0x7F80_0000 {
        return F80::inf(b >> 31 != 0);
    }
    F80::from_f32_bits(b, fl)
}

fn from_double(b: u64, fl: &mut u16) -> F80 {
    F80::from_f64_bits(b, fl)
}

// ---- packed decimal ------------------------------------------------------

fn from_packed(hi: u32, m: u64, env: Env, fl: &mut u16) -> F80 {
    let sign = hi >> 31 != 0;
    if hi >> 16 & 0x7FFF == 0x7FFF {
        return if m == 0 { F80::inf(sign) } else { F80 { sign, exp: 0x7FFF, man: m | 1 << 63 } };
    }
    let mut n = (hi & 15) as u64;
    for i in (0..16).rev() {
        n = n * 10 + (m >> (4 * i) & 15);
    }
    if n == 0 {
        return F80::zero(sign);
    }
    let mut e = (hi >> 24 & 15) * 100 + (hi >> 20 & 15) * 10 + (hi >> 16 & 15);
    e += (hi >> 12 & 15) * 1000;
    let e = if hi & 0x4000_0000 != 0 { -(e as i32) } else { e as i32 } - 16;
    let mut v = Big::from_u64(n).mul(fm::pow10(e));
    v.sign = sign;
    // Up to 10^27 the powers of ten are exact.
    if (0..=27).contains(&e) { finish(v, env, fl) } else { v.to_f80(env, fl) }
}

fn to_packed(v: F80, k: i32, rc: u8, exc: &mut u32) -> (u32, u64) {
    let s = (v.sign as u32) << 31;
    if v.exp == 0x7FFF {
        return (s | 0x7FFF_0000, if is_inf(v) { 0 } else { v.man });
    }
    if v.is_zero() {
        return (s, 0);
    }
    let x = Big::from_f80(v.abs());
    // Decimal exponent of the leading digit; the estimate can be one off.
    let mut e10 = (v.unpack().exp as f64 * std::f64::consts::LOG10_2).floor() as i32;
    if x.cmp_abs(&fm::pow10(e10 + 1)) != std::cmp::Ordering::Less {
        e10 += 1;
    }
    let mut digits = if k > 0 { k } else { e10 + 1 - k };
    if digits > 17 {
        if k > 17 {
            *exc |= OPERR;
        }
        digits = 17;
    }
    let digits = digits.max(1);
    let scaled = x.mul(fm::pow10(digits - 1 - e10));
    // Round to an integer in the current mode; ignore noise below 2^-60.
    let ip = if scaled.e < 0 { 0 } else { scaled.m >> (127 - scaled.e) };
    let frac = if scaled.e < 0 { scaled.m >> 1 >> (-scaled.e - 1).min(127) } else { scaled.m << scaled.e << 1 };
    let (mut ip, mut frac) = (ip as u64, (frac >> 64) as u64);
    if frac > !0 - (1 << 8) {
        ip += 1;
        frac = 0;
    } else if frac < 1 << 8 {
        frac = 0;
    }
    if frac != 0 {
        *exc |= INEX2;
    }
    let up = match rc {
        0 => frac > 1 << 63 || frac == 1 << 63 && ip & 1 != 0,
        1 => frac != 0 && v.sign,
        2 => frac != 0 && !v.sign,
        _ => false,
    };
    ip += up as u64;
    if ip >= 10u64.pow(digits as u32) {
        ip /= 10;
        e10 += 1;
    }
    let mut all = ip * 10u64.pow(17 - digits as u32);
    let mut m = 0u64;
    for i in 0..16 {
        m |= (all % 10) << (4 * i);
        all /= 10;
    }
    let ea = e10.unsigned_abs();
    let bcd = (ea / 100 % 10) << 24 | (ea / 10 % 10) << 20 | (ea % 10) << 16 | (ea / 1000) << 12;
    (s | (e10 < 0) as u32 * 0x4000_0000 | bcd | all as u32, m)
}
