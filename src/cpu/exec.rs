//! Instruction decoding and the integer instruction set.

use super::*;

/// A resolved operand location.
#[derive(Clone, Copy)]
enum Ea {
    D(usize),
    A(usize),
    M(u32),
    Imm(u32),
}

#[inline]
fn mask(sz: u8) -> u32 {
    match sz {
        1 => 0xFF,
        2 => 0xFFFF,
        _ => !0,
    }
}

#[inline]
fn msb(v: u32, sz: u8) -> bool {
    v >> (sz as u32 * 8 - 1) & 1 != 0
}

#[inline]
pub(super) fn sext(v: u32, sz: u8) -> u32 {
    match sz {
        1 => v as u8 as i8 as u32,
        2 => v as u16 as i16 as u32,
        _ => v,
    }
}

/// Size field in bits 7-6 of most instructions.
#[inline]
fn size(op: u16) -> u8 {
    1 << (op >> 6 & 3)
}

fn is_alterable(mode: u8, reg: u8) -> bool {
    mode != 1 && (mode < 7 || reg < 2)
}

fn is_control(mode: u8, reg: u8) -> bool {
    matches!(mode, 2 | 5 | 6) || mode == 7 && reg < 4
}

/// Follows an emulator opcode outside the ROM ("M6").
const CALL_MARK: u32 = 0x4D36;

impl<B: Bus> Cpu<B> {
    // ---- effective addresses ---------------------------------------------

    fn indexed(&mut self, base: u32) -> R<u32> {
        let ext = self.fetch()?;
        let r = (ext >> 12 & 7) as usize;
        let mut idx = if ext & 0x8000 != 0 { self.a[r] } else { self.d[r] };
        if ext & 0x800 == 0 {
            idx = sext(idx, 2);
        }
        if self.m000() {
            return Ok(base.wrapping_add(idx).wrapping_add(sext(ext as u32, 1)));
        }
        idx <<= ext >> 9 & 3;
        if ext & 0x100 == 0 {
            return Ok(base.wrapping_add(idx).wrapping_add(sext(ext as u32, 1)));
        }
        self.cycles += 4;
        let base = if ext & 0x80 != 0 { 0 } else { base };
        if ext & 0x40 != 0 {
            idx = 0;
        }
        let bd = match ext >> 4 & 3 {
            2 => sext(self.fetch()? as u32, 2),
            3 => self.fetch32()?,
            1 => 0,
            _ => return Err(ILLEGAL),
        };
        let inner = base.wrapping_add(bd);
        let sel = ext & 7;
        if sel == 0 {
            return Ok(inner.wrapping_add(idx));
        }
        let post = sel & 4 != 0;
        if post && ext & 0x40 != 0 || sel == 4 {
            return Err(ILLEGAL);
        }
        let od = match sel & 3 {
            2 => sext(self.fetch()? as u32, 2),
            3 => self.fetch32()?,
            _ => 0,
        };
        if post {
            let p = self.read(inner, 4)?;
            Ok(p.wrapping_add(idx).wrapping_add(od))
        } else {
            let p = self.read(inner.wrapping_add(idx), 4)?;
            Ok(p.wrapping_add(od))
        }
    }

    /// Address of a memory operand. Applies predecrement and postincrement.
    #[inline]
    pub(super) fn ea(&mut self, mode: u8, reg: u8, sz: u8) -> R<u32> {
        let r = reg as usize & 7;
        let step = |sz: u8| if sz == 1 && r == 7 { 2 } else { sz as u32 };
        match mode {
            2 => Ok(self.a[r]),
            3 => {
                let a = self.a[r];
                self.a[r] = a.wrapping_add(step(sz));
                Ok(a)
            }
            4 => {
                self.a[r] = self.a[r].wrapping_sub(step(sz));
                Ok(self.a[r])
            }
            5 => {
                let d = self.fetch()? as u32;
                Ok(self.a[r].wrapping_add(sext(d, 2)))
            }
            6 => self.indexed(self.a[r]),
            7 => match reg {
                0 => Ok(sext(self.fetch()? as u32, 2)),
                1 => self.fetch32(),
                2 => {
                    let pc = self.pc;
                    let d = self.fetch()? as u32;
                    Ok(pc.wrapping_add(sext(d, 2)))
                }
                3 => self.indexed(self.pc),
                _ => Err(ILLEGAL),
            },
            _ => Err(ILLEGAL),
        }
    }

    #[inline]
    fn loc(&mut self, op: u16, sz: u8) -> R<Ea> {
        let (mode, reg) = ((op >> 3 & 7) as u8, (op & 7) as u8);
        match mode {
            0 => Ok(Ea::D(reg as usize)),
            1 => Ok(Ea::A(reg as usize)),
            7 if reg == 4 => Ok(Ea::Imm(self.imm(sz)?)),
            _ => Ok(Ea::M(self.ea(mode, reg, sz)?)),
        }
    }

    /// Location of a data alterable operand; anything else is illegal.
    #[inline]
    fn alt(&mut self, op: u16, sz: u8) -> R<Ea> {
        if !is_alterable((op >> 3 & 7) as u8, (op & 7) as u8) {
            return Err(ILLEGAL);
        }
        self.loc(op, sz)
    }

    fn control(&mut self, op: u16) -> R<u32> {
        let (mode, reg) = ((op >> 3 & 7) as u8, (op & 7) as u8);
        if !is_control(mode, reg) {
            return Err(ILLEGAL);
        }
        self.ea(mode, reg, 4)
    }

    fn imm(&mut self, sz: u8) -> R<u32> {
        match sz {
            1 => Ok(self.fetch()? as u32 & 0xFF),
            2 => Ok(self.fetch()? as u32),
            _ => self.fetch32(),
        }
    }

    #[inline]
    fn get(&mut self, ea: Ea, sz: u8) -> R<u32> {
        match ea {
            Ea::D(r) => Ok(self.d[r] & mask(sz)),
            Ea::A(r) => Ok(self.a[r] & mask(sz)),
            Ea::M(a) => self.read(a, sz),
            Ea::Imm(v) => Ok(v),
        }
    }

    #[inline]
    fn set_d(&mut self, r: usize, sz: u8, v: u32) {
        let m = mask(sz);
        self.d[r] = self.d[r] & !m | v & m;
    }

    #[inline]
    fn put(&mut self, ea: Ea, sz: u8, v: u32) -> R<()> {
        match ea {
            Ea::D(r) => self.set_d(r, sz, v),
            Ea::A(r) => self.a[r] = sext(v, sz),
            Ea::M(a) => self.write(a, sz, v & mask(sz))?,
            Ea::Imm(_) => return Err(ILLEGAL),
        }
        Ok(())
    }

    /// Source operand of a data instruction (An only for word and long).
    #[inline]
    fn src(&mut self, op: u16, sz: u8) -> R<u32> {
        if sz == 1 && op >> 3 & 7 == 1 {
            return Err(ILLEGAL);
        }
        let ea = self.loc(op, sz)?;
        self.get(ea, sz)
    }

    // ---- arithmetic helpers ----------------------------------------------

    #[inline]
    fn logic(&mut self, v: u32, sz: u8) {
        self.n = msb(v, sz);
        self.z = v & mask(sz) == 0;
        self.v = false;
        self.c = false;
    }

    #[inline]
    fn add(&mut self, s: u32, d: u32, sz: u8) -> u32 {
        let m = mask(sz);
        let r = d.wrapping_add(s) & m;
        self.c = r < s & m;
        self.x = self.c;
        self.v = msb((s ^ r) & (d ^ r), sz);
        self.n = msb(r, sz);
        self.z = r == 0;
        r
    }

    #[inline]
    fn cmp(&mut self, s: u32, d: u32, sz: u8) -> u32 {
        let m = mask(sz);
        let r = d.wrapping_sub(s) & m;
        self.c = s & m > d & m;
        self.v = msb((s ^ d) & (r ^ d), sz);
        self.n = msb(r, sz);
        self.z = r == 0;
        r
    }

    #[inline]
    fn sub(&mut self, s: u32, d: u32, sz: u8) -> u32 {
        let r = self.cmp(s, d, sz);
        self.x = self.c;
        r
    }

    fn addx(&mut self, s: u32, d: u32, sz: u8) -> u32 {
        let r = (d as u64 + s as u64 + self.x as u64) as u32 & mask(sz);
        self.c = msb(s & d | !r & (s | d), sz);
        self.x = self.c;
        self.v = msb((s ^ r) & (d ^ r), sz);
        self.n = msb(r, sz);
        self.z &= r == 0;
        r
    }

    fn subx(&mut self, s: u32, d: u32, sz: u8) -> u32 {
        let r = d.wrapping_sub(s).wrapping_sub(self.x as u32) & mask(sz);
        self.c = msb(s & !d | r & (s | !d), sz);
        self.x = self.c;
        self.v = msb((s ^ d) & (r ^ d), sz);
        self.n = msb(r, sz);
        self.z &= r == 0;
        r
    }

    fn abcd(&mut self, s: u32, d: u32) -> u32 {
        let ss = d + s + self.x as u32;
        let bc = (d & s | !ss & d | !ss & s) & 0x88;
        let dc = (((ss + 0x66) ^ ss) & 0x110) >> 1;
        let cor = (bc | dc) - ((bc | dc) >> 2);
        let r = ss + cor;
        self.c = (bc | ss & !r) & 0x80 != 0;
        self.x = self.c;
        self.v = !ss & r & 0x80 != 0;
        self.n = r & 0x80 != 0;
        self.z &= r & 0xFF == 0;
        r & 0xFF
    }

    fn sbcd(&mut self, s: u32, d: u32) -> u32 {
        let dd = d.wrapping_sub(s).wrapping_sub(self.x as u32);
        let bc = (!d & s | dd & !d | dd & s) & 0x88;
        let cor = bc - (bc >> 2);
        let r = dd.wrapping_sub(cor);
        self.c = (bc | !dd & r) & 0x80 != 0;
        self.x = self.c;
        self.v = dd & !r & 0x80 != 0;
        self.n = r & 0x80 != 0;
        self.z &= r & 0xFF == 0;
        r & 0xFF
    }

    #[inline]
    pub(super) fn cond(&self, c: u16) -> bool {
        match c & 15 {
            0 => true,
            1 => false,
            2 => !self.c && !self.z,
            3 => self.c || self.z,
            4 => !self.c,
            5 => self.c,
            6 => !self.z,
            7 => self.z,
            8 => !self.v,
            9 => self.v,
            10 => !self.n,
            11 => self.n,
            12 => self.n == self.v,
            13 => self.n != self.v,
            14 => !self.z && self.n == self.v,
            _ => self.z || self.n != self.v,
        }
    }

    #[inline]
    pub(super) fn jump(&mut self, to: u32) {
        self.pc = to;
        self.jumped = true;
        self.cycles += 4;
    }

    // ---- decoder ---------------------------------------------------------

    #[inline]
    pub(super) fn execute(&mut self, op: u16) -> R<()> {
        match op >> 12 {
            0x0 => self.group0(op),
            0x1 => self.op_move(op, 1),
            0x2 => self.op_move(op, 4),
            0x3 => self.op_move(op, 2),
            0x4 => self.group4(op),
            0x5 => self.group5(op),
            0x6 => self.branch(op),
            0x7 => {
                if op & 0x100 != 0 {
                    // Not a Motorola instruction: calls from the drivers of
                    // the emulator. Drivers that Mac OS copies to memory
                    // have a second word to tell them from bad code.
                    if op >> 8 == 0x71 {
                        let rom = self.peek_addr(self.ipc).is_some_and(|p| p >> 28 == 4);
                        if rom || self.read(self.pc, 2)? == CALL_MARK {
                            if !rom {
                                self.pc = self.pc.wrapping_add(2);
                            }
                            self.service = op as u8;
                            return Ok(());
                        }
                    }
                    return Err(ILLEGAL);
                }
                let v = sext(op as u32, 1);
                self.d[(op >> 9 & 7) as usize] = v;
                self.logic(v, 4);
                Ok(())
            }
            0x8 => self.group8(op),
            0x9 | 0xD => self.addsub(op),
            0xA => Err(Exc::Fault(10)),
            0xB => self.group_b(op),
            0xC => self.group_c(op),
            0xE => self.shifts(op),
            _ => {
                if self.m000() {
                    return Err(LINE_F);
                }
                match op >> 9 & 7 {
                    0 => self.mmu_op(op),
                    1 => self.fpu_op(op),
                    _ => Err(LINE_F),
                }
            }
        }
    }

    fn op_move(&mut self, op: u16, sz: u8) -> R<()> {
        let v = self.src(op, sz)?;
        let (mode, reg) = ((op >> 6 & 7) as u8, (op >> 9 & 7) as u8);
        match mode {
            0 => self.set_d(reg as usize, sz, v),
            1 => {
                if sz == 1 {
                    return Err(ILLEGAL);
                }
                self.a[reg as usize] = sext(v, sz);
                return Ok(());
            }
            7 if reg > 1 => return Err(ILLEGAL),
            _ => {
                let a = self.ea(mode, reg, sz)?;
                self.write(a, sz, v)?;
            }
        }
        self.logic(v, sz);
        Ok(())
    }

    fn group0(&mut self, op: u16) -> R<()> {
        if op & 0x100 != 0 {
            if op & 0x38 == 8 {
                return self.movep(op);
            }
            let n = self.d[(op >> 9 & 7) as usize];
            return self.bit(op, n, true);
        }
        let sel = op >> 9 & 7;
        if op & 0xC0 == 0xC0 {
            return match sel {
                4 => {
                    let n = self.fetch()? as u32;
                    self.bit(op, n, false)
                }
                _ if self.m000() => Err(ILLEGAL),
                0..=2 => self.cmp2(op),
                5..=7 => self.cas(op),
                _ => Err(ILLEGAL),
            };
        }
        let sz = size(op);
        match sel {
            4 => {
                let n = self.fetch()? as u32;
                return self.bit(op, n, false);
            }
            7 => return self.moves(op, sz),
            _ => {}
        }
        if op & 0x3F == 0x3C && matches!(sel, 0 | 1 | 5) {
            // Logical operation on CCR or SR.
            let i = self.fetch()?;
            let whole = match sz {
                1 => false,
                2 => true,
                _ => return Err(ILLEGAL),
            };
            if whole && !self.s {
                return Err(PRIVILEGE);
            }
            let old = if whole { self.sr() } else { self.ccr() as u16 };
            let i = if whole { i } else { i & 0xFF };
            let v = match sel {
                0 => old | i,
                1 => old & i,
                _ => old ^ i,
            };
            if whole {
                self.set_sr(v);
            } else {
                self.set_ccr(v as u8);
            }
            return Ok(());
        }
        let i = self.imm(sz)?;
        if sel == 6 {
            // CMPI; PC-relative operands are allowed from the 68020 on.
            let pcrel = op & 0x38 == 0x38 && matches!(op & 7, 2 | 3) && !self.m000();
            let ea = if pcrel { self.loc(op, sz)? } else { self.alt(op, sz)? };
            let d = self.get(ea, sz)?;
            self.cmp(i, d, sz);
            return Ok(());
        }
        let ea = self.alt(op, sz)?;
        let d = self.get(ea, sz)?;
        let flags = self.ccr();
        let v = match sel {
            0 => d | i,
            1 => d & i,
            2 => self.sub(i, d, sz),
            3 => self.add(i, d, sz),
            _ => d ^ i,
        };
        if !matches!(sel, 2 | 3) {
            self.logic(v, sz);
        }
        self.put_rmw(ea, sz, v, flags)
    }

    /// Write back a result; on a fault the condition codes are restored so
    /// that the restarted instruction starts from the same state.
    #[inline]
    fn put_rmw(&mut self, ea: Ea, sz: u8, v: u32, flags: u8) -> R<()> {
        let r = self.put(ea, sz, v);
        if r.is_err() {
            self.set_ccr(flags);
        }
        r
    }

    fn bit(&mut self, op: u16, n: u32, dynamic: bool) -> R<()> {
        let kind = op >> 6 & 3;
        let (mode, reg) = (op >> 3 & 7, (op & 7) as usize);
        if mode == 0 {
            let b = 1u32 << (n & 31);
            self.z = self.d[reg] & b == 0;
            match kind {
                0 => {}
                1 => self.d[reg] ^= b,
                2 => self.d[reg] &= !b,
                _ => self.d[reg] |= b,
            }
            return Ok(());
        }
        let ea = if kind == 0 {
            if mode == 1 || (op & 0x3F == 0x3C && !dynamic) {
                return Err(ILLEGAL);
            }
            self.loc(op, 1)?
        } else {
            self.alt(op, 1)?
        };
        let v = self.get(ea, 1)?;
        let b = 1u32 << (n & 7);
        match kind {
            0 => {}
            1 => self.put(ea, 1, v ^ b)?,
            2 => self.put(ea, 1, v & !b)?,
            _ => self.put(ea, 1, v | b)?,
        }
        self.z = v & b == 0;
        Ok(())
    }

    fn movep(&mut self, op: u16) -> R<()> {
        let disp = self.fetch()? as u32;
        let a = self.a[(op & 7) as usize].wrapping_add(sext(disp, 2));
        let r = (op >> 9 & 7) as usize;
        let n = if op & 0x40 != 0 { 4 } else { 2 };
        if op & 0x80 != 0 {
            for i in 0..n {
                let b = self.d[r] >> (8 * (n - 1 - i)) & 0xFF;
                self.write(a.wrapping_add(2 * i), 1, b)?;
            }
        } else {
            let mut v = 0;
            for i in 0..n {
                v = v << 8 | self.read(a.wrapping_add(2 * i), 1)?;
            }
            self.set_d(r, n as u8, v);
        }
        Ok(())
    }

    fn moves(&mut self, op: u16, sz: u8) -> R<()> {
        if self.m000() || !is_alterable((op >> 3 & 7) as u8, (op & 7) as u8) || op & 0x38 == 0 {
            return Err(ILLEGAL);
        }
        if !self.s {
            return Err(PRIVILEGE);
        }
        let ext = self.fetch()?;
        let r = (ext >> 12 & 7) as usize;
        let areg = ext & 0x8000 != 0;
        let old = if areg { self.a[r] } else { self.d[r] };
        let a = self.ea((op >> 3 & 7) as u8, (op & 7) as u8, sz)?;
        if ext & 0x800 != 0 {
            self.write_fc(a, sz, self.dfc, old & mask(sz))
        } else {
            let v = self.read_fc(a, sz, self.sfc)?;
            if areg {
                self.a[r] = sext(v, sz);
            } else {
                self.set_d(r, sz, v);
            }
            Ok(())
        }
    }

    /// CMP2 and CHK2.
    fn cmp2(&mut self, op: u16) -> R<()> {
        let sz = 1u8 << (op >> 9 & 3);
        let ext = self.fetch()?;
        let a = self.control(op)?;
        let lo = sext(self.read(a, sz)?, sz);
        let hi = sext(self.read(a.wrapping_add(sz as u32), sz)?, sz);
        let r = (ext >> 12 & 7) as usize;
        let v = if ext & 0x8000 != 0 { self.a[r] } else { sext(self.d[r], sz) };
        self.z = v == lo || v == hi;
        // Works for signed and unsigned bounds alike: distance from the low one.
        self.c = v.wrapping_sub(lo) > hi.wrapping_sub(lo);
        if ext & 0x800 != 0 && self.c {
            return Err(Exc::Trap2(6));
        }
        Ok(())
    }

    fn cas(&mut self, op: u16) -> R<()> {
        let sz = 1u8 << ((op >> 9 & 3) - 1);
        if op & 0x3F == 0x3C {
            if sz == 1 {
                return Err(ILLEGAL);
            }
            return self.cas2(sz);
        }
        if !is_alterable((op >> 3 & 7) as u8, (op & 7) as u8) || op & 0x38 == 0 {
            return Err(ILLEGAL);
        }
        let ext = self.fetch()?;
        let (dc, du) = ((ext & 7) as usize, (ext >> 6 & 7) as usize);
        let a = self.ea((op >> 3 & 7) as u8, (op & 7) as u8, sz)?;
        let v = self.read(a, sz)?;
        if v == self.d[dc] & mask(sz) {
            self.write(a, sz, self.d[du] & mask(sz))?;
        }
        self.cmp(self.d[dc], v, sz);
        if !self.z {
            self.set_d(dc, sz, v);
        }
        Ok(())
    }

    fn cas2(&mut self, sz: u8) -> R<()> {
        let e1 = self.fetch()?;
        let e2 = self.fetch()?;
        let rn = |c: &Self, e: u16| {
            let r = (e >> 12 & 7) as usize;
            if e & 0x8000 != 0 { c.a[r] } else { c.d[r] }
        };
        let (a1, a2) = (rn(self, e1), rn(self, e2));
        let v1 = self.read(a1, sz)?;
        let v2 = self.read(a2, sz)?;
        let (c1, c2) = ((e1 & 7) as usize, (e2 & 7) as usize);
        self.cmp(self.d[c1], v1, sz);
        if self.z {
            self.cmp(self.d[c2], v2, sz);
        }
        if self.z {
            self.write(a1, sz, self.d[(e1 >> 6 & 7) as usize] & mask(sz))?;
            self.write(a2, sz, self.d[(e2 >> 6 & 7) as usize] & mask(sz))?;
        } else {
            self.set_d(c2, sz, v2);
            self.set_d(c1, sz, v1);
        }
        Ok(())
    }

    fn group4(&mut self, op: u16) -> R<()> {
        let reg = (op & 7) as usize;
        let mode = op >> 3 & 7;
        if op & 0x100 != 0 {
            let r = (op >> 9 & 7) as usize;
            return match op >> 6 & 3 {
                3 if mode == 0 && r == 4 && !self.m000() => {
                    // EXTB.L
                    self.d[reg] = sext(self.d[reg], 1);
                    self.logic(self.d[reg], 4);
                    Ok(())
                }
                3 => {
                    self.a[r] = self.control(op)?;
                    Ok(())
                }
                k @ (0 | 2) if k == 2 || !self.m000() => {
                    let sz = if k == 2 { 2 } else { 4 };
                    if mode == 1 {
                        return Err(ILLEGAL);
                    }
                    let bound = sext(self.src(op, sz)?, sz) as i32;
                    let v = sext(self.d[r], sz) as i32;
                    self.cycles += 8;
                    if v < 0 || v > bound {
                        self.n = v < 0;
                        return Err(Exc::Trap2(6));
                    }
                    Ok(())
                }
                _ => Err(ILLEGAL),
            };
        }
        match op >> 6 & 0x3F {
            0x03 => {
                // MOVE from SR; privileged from the 68010 on.
                if !self.s && !self.m000() {
                    return Err(PRIVILEGE);
                }
                let ea = self.alt(op, 2)?;
                self.put(ea, 2, self.sr() as u32)
            }
            0x0B if !self.m000() => {
                let ea = self.alt(op, 2)?;
                self.put(ea, 2, self.ccr() as u32)
            }
            0x13 => {
                if mode == 1 {
                    return Err(ILLEGAL);
                }
                let v = self.src(op, 2)?;
                self.set_ccr(v as u8);
                Ok(())
            }
            0x1B => {
                if mode == 1 {
                    return Err(ILLEGAL);
                }
                if !self.s {
                    return Err(PRIVILEGE);
                }
                let v = self.src(op, 2)?;
                self.set_sr(v as u16);
                Ok(())
            }
            k @ (0x00..=0x02 | 0x08..=0x0A | 0x10..=0x12 | 0x18..=0x1A) => {
                let sz = size(op);
                let ea = self.alt(op, sz)?;
                let flags = self.ccr();
                let v = match k >> 3 {
                    0 => {
                        let d = self.get(ea, sz)?;
                        self.subx(d, 0, sz)
                    }
                    1 => {
                        self.logic(0, sz);
                        0
                    }
                    2 => {
                        let d = self.get(ea, sz)?;
                        self.sub(d, 0, sz)
                    }
                    _ => {
                        let v = !self.get(ea, sz)?;
                        self.logic(v, sz);
                        v
                    }
                };
                self.put_rmw(ea, sz, v, flags)
            }
            0x20 => {
                if mode == 1 {
                    if self.m000() {
                        return Err(ILLEGAL);
                    }
                    let d = self.fetch32()?;
                    return self.link(reg, d);
                }
                let ea = self.alt(op, 1)?;
                let d = self.get(ea, 1)?;
                let flags = self.ccr();
                let v = self.sbcd(d, 0);
                self.put_rmw(ea, 1, v, flags)
            }
            0x21 => match mode {
                0 => {
                    self.d[reg] = self.d[reg].rotate_left(16);
                    self.logic(self.d[reg], 4);
                    Ok(())
                }
                1 => Err(ILLEGAL), // BKPT without a debugger attached
                _ => {
                    let a = self.control(op)?;
                    self.push32(a)
                }
            },
            0x22 | 0x23 if mode == 0 => {
                if op & 0x40 == 0 {
                    let v = sext(self.d[reg], 1);
                    self.set_d(reg, 2, v);
                    self.logic(v, 2);
                } else {
                    self.d[reg] = sext(self.d[reg], 2);
                    self.logic(self.d[reg], 4);
                }
                Ok(())
            }
            0x22 | 0x23 | 0x32 | 0x33 => self.movem(op),
            0x28..=0x2A => {
                let sz = size(op);
                let v = if self.m000() {
                    let ea = self.alt(op, sz)?;
                    self.get(ea, sz)?
                } else {
                    self.src(op, sz)?
                };
                self.logic(v, sz);
                Ok(())
            }
            0x2B => {
                if op == 0x4AFC {
                    return Err(ILLEGAL);
                }
                let ea = self.alt(op, 1)?;
                let v = self.get(ea, 1)?;
                self.put(ea, 1, v | 0x80)?;
                self.logic(v, 1);
                Ok(())
            }
            0x30 | 0x31 if !self.m000() => self.muldiv_long(op),
            0x39 => self.group4e(op),
            0x3A | 0x3B => {
                let a = self.control(op)?;
                if op & 0x40 == 0 {
                    if a & 1 == 0 {
                        self.push32(self.pc)?;
                    }
                }
                self.jump(a);
                Ok(())
            }
            _ => Err(ILLEGAL),
        }
    }

    fn link(&mut self, reg: usize, disp: u32) -> R<()> {
        // LINK A7 pushes the already decremented stack pointer.
        let sp = self.a[7].wrapping_sub(4);
        let v = if reg == 7 { sp } else { self.a[reg] };
        self.write(sp, 4, v)?;
        self.a[reg] = sp;
        self.a[7] = sp.wrapping_add(disp);
        Ok(())
    }

    fn group4e(&mut self, op: u16) -> R<()> {
        let reg = (op & 7) as usize;
        match op & 0xFF {
            0x40..=0x4F => Err(Exc::Trap(32 + (op as u8 & 15))),
            0x50..=0x57 => {
                let d = self.fetch()? as u32;
                self.link(reg, sext(d, 2))
            }
            0x58..=0x5F => {
                let sp = self.a[reg];
                let v = self.read(sp, 4)?;
                self.a[7] = sp.wrapping_add(4);
                self.a[reg] = v;
                Ok(())
            }
            0x60..=0x6F => {
                if !self.s {
                    return Err(PRIVILEGE);
                }
                if op & 8 == 0 {
                    self.usp = self.a[reg];
                } else {
                    self.a[reg] = self.usp;
                }
                Ok(())
            }
            0x70 => {
                if !self.s {
                    return Err(PRIVILEGE);
                }
                self.bus.reset();
                self.cycles += 500;
                Ok(())
            }
            0x71 => Ok(()),
            0x72 => {
                if !self.s {
                    return Err(PRIVILEGE);
                }
                let v = self.fetch()?;
                self.set_sr(v);
                self.stopped = true;
                Ok(())
            }
            0x73 => {
                if !self.s {
                    return Err(PRIVILEGE);
                }
                self.cycles += 14;
                self.rte()
            }
            0x74 if !self.m000() => {
                let d = self.fetch()? as u32;
                let pc = self.pop32()?;
                self.a[7] = self.a[7].wrapping_add(sext(d, 2));
                self.jump(pc);
                Ok(())
            }
            0x75 => {
                let pc = self.pop32()?;
                self.jump(pc);
                Ok(())
            }
            0x76 => {
                if self.v {
                    return Err(Exc::Trap2(7));
                }
                Ok(())
            }
            0x77 => {
                let ccr = self.pop16()?;
                let pc = self.pop32()?;
                self.set_ccr(ccr as u8);
                self.jump(pc);
                Ok(())
            }
            0x7A | 0x7B if !self.m000() => self.movec(op),
            _ => Err(ILLEGAL),
        }
    }

    fn movec(&mut self, op: u16) -> R<()> {
        if !self.s {
            return Err(PRIVILEGE);
        }
        let ext = self.fetch()?;
        let r = (ext >> 12) as usize;
        if op & 1 == 0 {
            let v = match ext & 0xFFF {
                0x000 => self.sfc as u32,
                0x001 => self.dfc as u32,
                0x002 => self.cacr,
                0x800 => self.usp,
                0x801 => self.vbr,
                0x802 => self.caar,
                0x803 => if self.m { self.a[7] } else { self.msp },
                0x804 => if self.m { self.isp } else { self.a[7] },
                _ => return Err(ILLEGAL),
            };
            if r < 8 {
                self.d[r] = v;
            } else {
                self.a[r - 8] = v;
            }
        } else {
            let v = if r < 8 { self.d[r] } else { self.a[r - 8] };
            match ext & 0xFFF {
                0x000 => self.sfc = v as u8 & 7,
                0x001 => self.dfc = v as u8 & 7,
                // The cache clear bits always read as zero.
                0x002 => self.cacr = v & 0x3313,
                0x800 => self.usp = v,
                0x801 => self.vbr = v,
                0x802 => self.caar = v,
                0x803 => *(if self.m { &mut self.a[7] } else { &mut self.msp }) = v,
                0x804 => *(if self.m { &mut self.isp } else { &mut self.a[7] }) = v,
                _ => return Err(ILLEGAL),
            }
        }
        Ok(())
    }

    fn movem(&mut self, op: u16) -> R<()> {
        let list = self.fetch()?;
        let sz: u8 = if op & 0x40 != 0 { 4 } else { 2 };
        let (mode, reg) = ((op >> 3 & 7) as u8, (op & 7) as usize);
        let step = sz as u32;
        let to_reg = op & 0x400 != 0;
        if to_reg {
            let mut a = if mode == 3 { self.a[reg] } else { self.control(op)? };
            // Load everything before touching the registers, so that a page
            // fault halfway can restart the instruction.
            let mut vals = [0u32; 16];
            for (i, v) in vals.iter_mut().enumerate() {
                if list >> i & 1 != 0 {
                    *v = sext(self.read(a, sz)?, sz);
                    a = a.wrapping_add(step);
                }
            }
            for (i, v) in vals.iter().enumerate() {
                if list >> i & 1 != 0 {
                    if i < 8 {
                        self.d[i] = *v;
                    } else {
                        self.a[i - 8] = *v;
                    }
                }
            }
            if mode == 3 {
                self.a[reg] = a;
            }
            return Ok(());
        }
        if mode == 4 {
            let mut a = self.a[reg];
            for i in 0..16 {
                if list >> i & 1 != 0 {
                    let r = 15 - i;
                    a = a.wrapping_sub(step);
                    let mut v = if r < 8 { self.d[r] } else { self.a[r - 8] };
                    if r == reg + 8 && !self.m000() {
                        v = v.wrapping_sub(step);
                    }
                    self.write(a, sz, v & mask(sz))?;
                }
            }
            self.a[reg] = a;
            return Ok(());
        }
        if !is_control(mode, reg as u8) || !is_alterable(mode, reg as u8) {
            return Err(ILLEGAL);
        }
        let mut a = self.ea(mode, reg as u8, sz)?;
        for r in 0..16 {
            if list >> r & 1 != 0 {
                let v = if r < 8 { self.d[r] } else { self.a[r - 8] };
                self.write(a, sz, v & mask(sz))?;
                a = a.wrapping_add(step);
            }
        }
        Ok(())
    }

    /// MULU.L, MULS.L, DIVU.L, DIVS.L and their 64-bit forms.
    fn muldiv_long(&mut self, op: u16) -> R<()> {
        if op >> 3 & 7 == 1 {
            return Err(ILLEGAL);
        }
        let ext = self.fetch()?;
        let s = self.src(op, 4)?;
        let (lo, hi) = ((ext >> 12 & 7) as usize, (ext & 7) as usize);
        let signed = ext & 0x800 != 0;
        let wide = ext & 0x400 != 0;
        if op & 0x40 == 0 {
            self.cycles += 40;
            let p = if signed {
                (s as i32 as i64 * self.d[lo] as i32 as i64) as u64
            } else {
                s as u64 * self.d[lo] as u64
            };
            self.c = false;
            if wide {
                self.d[hi] = (p >> 32) as u32;
                self.d[lo] = p as u32;
                self.n = (p as i64) < 0;
                self.z = p == 0;
                self.v = false;
            } else {
                self.d[lo] = p as u32;
                self.n = (p as i32) < 0;
                self.z = p as u32 == 0;
                self.v = if signed { p as i64 != p as i32 as i64 } else { p >> 32 != 0 };
            }
            return Ok(());
        }
        self.cycles += 76;
        self.c = false;
        if s == 0 {
            return Err(Exc::Trap2(5));
        }
        let (q, r, over) = if signed {
            let n = if wide {
                ((self.d[hi] as u64) << 32 | self.d[lo] as u64) as i64 as i128
            } else {
                self.d[lo] as i32 as i128
            };
            let d = s as i32 as i128;
            let q = n / d;
            (q as u32, (n % d) as u32, q != q as i32 as i128)
        } else {
            let n = if wide { (self.d[hi] as u64) << 32 | self.d[lo] as u64 } else { self.d[lo] as u64 };
            let q = n / s as u64;
            (q as u32, (n % s as u64) as u32, q >> 32 != 0)
        };
        self.v = over;
        if !over {
            self.d[hi] = r;
            self.d[lo] = q;
            self.n = (q as i32) < 0;
            self.z = q == 0;
        }
        Ok(())
    }

    fn group5(&mut self, op: u16) -> R<()> {
        let (mode, reg) = (op >> 3 & 7, (op & 7) as usize);
        if op & 0xC0 == 0xC0 {
            let c = self.cond(op >> 8);
            if mode == 1 {
                let at = self.pc;
                let d = sext(self.fetch()? as u32, 2);
                if !c {
                    let n = (self.d[reg] as u16).wrapping_sub(1);
                    self.set_d(reg, 2, n as u32);
                    if n != 0xFFFF {
                        self.jump(at.wrapping_add(d));
                    }
                }
                return Ok(());
            }
            if mode == 7 && matches!(reg, 2..=4) && !self.m000() {
                self.pc = self.pc.wrapping_add([2, 4, 0][reg - 2]);
                return if c { Err(Exc::Trap2(7)) } else { Ok(()) };
            }
            let ea = self.alt(op, 1)?;
            return self.put(ea, 1, if c { 0xFF } else { 0 });
        }
        let sz = size(op);
        let n = match op >> 9 & 7 {
            0 => 8,
            n => n as u32,
        };
        if mode == 1 {
            if sz == 1 {
                return Err(ILLEGAL);
            }
            self.a[reg] = if op & 0x100 != 0 { self.a[reg].wrapping_sub(n) } else { self.a[reg].wrapping_add(n) };
            return Ok(());
        }
        let ea = self.alt(op, sz)?;
        let d = self.get(ea, sz)?;
        let flags = self.ccr();
        let v = if op & 0x100 != 0 { self.sub(n, d, sz) } else { self.add(n, d, sz) };
        self.put_rmw(ea, sz, v, flags)
    }

    #[inline]
    fn branch(&mut self, op: u16) -> R<()> {
        let at = self.pc;
        let d = match op as u8 {
            0 => sext(self.fetch()? as u32, 2),
            0xFF if !self.m000() => self.fetch32()?,
            d => sext(d as u32, 1),
        };
        let to = at.wrapping_add(d);
        match op >> 8 & 15 {
            1 => {
                self.push32(self.pc)?;
                self.jump(to);
            }
            c => {
                if self.cond(c) {
                    self.jump(to);
                }
            }
        }
        Ok(())
    }

    /// Operands of ABCD, SBCD, ADDX and SUBX: registers or predecrement.
    fn pair(&mut self, op: u16, sz: u8) -> R<(u32, u32, Ea)> {
        let (y, x) = ((op & 7) as u8, (op >> 9 & 7) as u8);
        if op & 8 == 0 {
            return Ok((self.d[y as usize] & mask(sz), self.d[x as usize] & mask(sz), Ea::D(x as usize)));
        }
        let a = self.ea(4, y, sz)?;
        let s = self.read(a, sz)?;
        let b = self.ea(4, x, sz)?;
        let d = self.read(b, sz)?;
        Ok((s, d, Ea::M(b)))
    }

    fn group8(&mut self, op: u16) -> R<()> {
        let r = (op >> 9 & 7) as usize;
        match op >> 6 & 7 {
            3 => self.div_word(op, r, false),
            7 => self.div_word(op, r, true),
            4 if op & 0x30 == 0 => {
                let (s, d, ea) = self.pair(op, 1)?;
                let flags = self.ccr();
                let v = self.sbcd(s, d);
                self.put_rmw(ea, 1, v, flags)
            }
            5 if op & 0x30 == 0 && !self.m000() => {
                // PACK
                let adj = self.fetch()? as u32;
                let v = if op & 8 == 0 {
                    self.d[(op & 7) as usize]
                } else {
                    let a = self.ea(4, (op & 7) as u8, 2)?;
                    self.read(a, 2)?
                };
                let v = v.wrapping_add(adj);
                let v = v >> 4 & 0xF0 | v & 0x0F;
                if op & 8 == 0 {
                    self.set_d(r, 1, v);
                    Ok(())
                } else {
                    let a = self.ea(4, r as u8, 1)?;
                    self.write(a, 1, v)
                }
            }
            6 if op & 0x30 == 0 && !self.m000() => {
                // UNPK
                let adj = self.fetch()? as u32;
                let v = if op & 8 == 0 {
                    self.d[(op & 7) as usize]
                } else {
                    let a = self.ea(4, (op & 7) as u8, 1)?;
                    self.read(a, 1)?
                };
                let v = ((v & 0xF0) << 4 | v & 0x0F).wrapping_add(adj) & 0xFFFF;
                if op & 8 == 0 {
                    self.set_d(r, 2, v);
                    Ok(())
                } else {
                    let a = self.ea(4, r as u8, 2)?;
                    self.write(a, 2, v)
                }
            }
            _ => self.and_or(op, r, |s, d| s | d),
        }
    }

    #[inline]
    fn and_or(&mut self, op: u16, r: usize, f: impl Fn(u32, u32) -> u32) -> R<()> {
        let sz = size(op);
        if op & 0x100 == 0 {
            if op & 0x38 == 8 {
                return Err(ILLEGAL);
            }
            let v = f(self.src(op, sz)?, self.d[r]);
            self.set_d(r, sz, v);
            self.logic(v, sz);
            Ok(())
        } else {
            if op & 0x38 == 0 {
                return Err(ILLEGAL);
            }
            let ea = self.alt(op, sz)?;
            let v = f(self.get(ea, sz)?, self.d[r]);
            self.put(ea, sz, v)?;
            self.logic(v, sz);
            Ok(())
        }
    }

    fn div_word(&mut self, op: u16, r: usize, signed: bool) -> R<()> {
        if op & 0x38 == 8 {
            return Err(ILLEGAL);
        }
        let s = self.src(op, 2)?;
        self.cycles += 42;
        self.c = false;
        if s == 0 {
            return Err(Exc::Trap2(5));
        }
        let n = self.d[r];
        let (q, rem, over) = if signed {
            let (n, d) = (n as i32 as i64, s as u16 as i16 as i64);
            let q = n / d;
            (q as u32, (n % d) as u32, q != q as i16 as i64)
        } else {
            (n / s, n % s, n / s > 0xFFFF)
        };
        self.v = over;
        if over {
            // Undefined by the manual; this is what the chips do.
            self.n = true;
            self.z = false;
            // Sierra games divide the clock by 43200 (half a day) to get the
            // time. That overflows since September 1993, their time then
            // stands still and they wait forever. A real Mac has the same
            // problem; here they get the remainder that they are after.
            if op & 0xF1FF == 0x80FC && s == 43200 && !self.m000() {
                self.d[r] = rem << 16 | q & 0xFFFF;
            }
        } else {
            self.d[r] = rem << 16 | q & 0xFFFF;
            self.n = msb(q, 2);
            self.z = q & 0xFFFF == 0;
        }
        Ok(())
    }

    fn addsub(&mut self, op: u16) -> R<()> {
        let r = (op >> 9 & 7) as usize;
        let is_add = op & 0x4000 != 0;
        if op & 0xC0 == 0xC0 {
            let sz = if op & 0x100 != 0 { 4 } else { 2 };
            let v = sext(self.src(op, sz)?, sz);
            self.a[r] = if is_add { self.a[r].wrapping_add(v) } else { self.a[r].wrapping_sub(v) };
            return Ok(());
        }
        let sz = size(op);
        if op & 0x100 == 0 {
            let s = self.src(op, sz)?;
            let d = self.d[r] & mask(sz);
            let v = if is_add { self.add(s, d, sz) } else { self.sub(s, d, sz) };
            self.set_d(r, sz, v);
            return Ok(());
        }
        if op & 0x30 == 0 {
            let (s, d, ea) = self.pair(op, sz)?;
            let flags = self.ccr();
            let v = if is_add { self.addx(s, d, sz) } else { self.subx(s, d, sz) };
            return self.put_rmw(ea, sz, v, flags);
        }
        let ea = self.alt(op, sz)?;
        let d = self.get(ea, sz)?;
        let s = self.d[r] & mask(sz);
        let flags = self.ccr();
        let v = if is_add { self.add(s, d, sz) } else { self.sub(s, d, sz) };
        self.put_rmw(ea, sz, v, flags)
    }

    fn group_b(&mut self, op: u16) -> R<()> {
        let r = (op >> 9 & 7) as usize;
        if op & 0xC0 == 0xC0 {
            let sz = if op & 0x100 != 0 { 4 } else { 2 };
            let v = sext(self.src(op, sz)?, sz);
            self.cmp(v, self.a[r], 4);
            return Ok(());
        }
        let sz = size(op);
        if op & 0x100 == 0 {
            let s = self.src(op, sz)?;
            self.cmp(s, self.d[r], sz);
            return Ok(());
        }
        if op & 0x38 == 8 {
            // CMPM
            let a = self.ea(3, (op & 7) as u8, sz)?;
            let s = self.read(a, sz)?;
            let b = self.ea(3, r as u8, sz)?;
            let d = self.read(b, sz)?;
            self.cmp(s, d, sz);
            return Ok(());
        }
        let ea = self.alt(op, sz)?;
        let v = self.get(ea, sz)? ^ self.d[r] & mask(sz);
        self.put(ea, sz, v)?;
        self.logic(v, sz);
        Ok(())
    }

    fn group_c(&mut self, op: u16) -> R<()> {
        let r = (op >> 9 & 7) as usize;
        let y = (op & 7) as usize;
        match op >> 6 & 7 {
            k @ (3 | 7) => {
                if op & 0x38 == 8 {
                    return Err(ILLEGAL);
                }
                let s = self.src(op, 2)?;
                let v = if k == 3 { s * (self.d[r] & 0xFFFF) } else { sext(s, 2).wrapping_mul(sext(self.d[r], 2)) };
                self.cycles += 25;
                self.d[r] = v;
                self.logic(v, 4);
                Ok(())
            }
            4 if op & 0x30 == 0 => {
                let (s, d, ea) = self.pair(op, 1)?;
                let flags = self.ccr();
                let v = self.abcd(s, d);
                self.put_rmw(ea, 1, v, flags)
            }
            5 if op & 0x38 == 0 => {
                self.d.swap(r, y);
                Ok(())
            }
            5 if op & 0x38 == 8 => {
                self.a.swap(r, y);
                Ok(())
            }
            6 if op & 0x38 == 8 => {
                std::mem::swap(&mut self.d[r], &mut self.a[y]);
                Ok(())
            }
            _ => self.and_or(op, r, |s, d| s & d),
        }
    }

    // ---- shifts and bit fields -------------------------------------------

    fn shift(&mut self, kind: u16, left: bool, v: u32, n: u32, sz: u8) -> u32 {
        let bits = sz as u32 * 8;
        let m = mask(sz);
        let v = v & m;
        let mut r = v;
        self.v = false;
        match (kind, left) {
            (0, true) | (1, true) => {
                if n > 0 {
                    self.c = n <= bits && v >> (bits - n) & 1 != 0;
                    self.x = self.c;
                    r = if n >= bits { 0 } else { v << n & m };
                    if kind == 0 {
                        // Overflow when the sign bit changed at any point.
                        self.v = if n >= bits {
                            v != 0
                        } else {
                            let top = m & !(m >> (n + 1).min(31) >> (n + 1 == 32) as u32);
                            v & top != 0 && v & top != top
                        };
                    }
                } else {
                    self.c = false;
                }
            }
            (0, false) => {
                if n > 0 {
                    let s = sext(v, sz) as i32;
                    self.c = (s >> (n - 1).min(31)) & 1 != 0;
                    self.x = self.c;
                    r = (s >> n.min(31)) as u32 & m;
                } else {
                    self.c = false;
                }
            }
            (1, false) => {
                if n > 0 {
                    self.c = n <= bits && v >> (n - 1) & 1 != 0;
                    self.x = self.c;
                    r = if n >= bits { 0 } else { v >> n };
                } else {
                    self.c = false;
                }
            }
            (2, _) => {
                // Rotate through the extend bit: one bit wider than the operand.
                let w = bits + 1;
                let k = n % w;
                let k = if left { k } else { (w - k) % w };
                let all = v as u64 | (self.x as u64) << bits;
                let t = (all << k | all >> (w - k)) & ((1u64 << w) - 1);
                r = t as u32 & m;
                self.x = t >> bits & 1 != 0;
                self.c = self.x;
            }
            _ => {
                let k = n % bits;
                let k = if left { k } else { (bits - k) % bits };
                r = if k == 0 { v } else { (v << k | v >> (bits - k)) & m };
                self.c = n > 0 && if left { r & 1 != 0 } else { msb(r, sz) };
            }
        }
        self.n = msb(r, sz);
        self.z = r == 0;
        r
    }

    fn shifts(&mut self, op: u16) -> R<()> {
        let left = op & 0x100 != 0;
        if op & 0xC0 == 0xC0 {
            if op & 0x800 != 0 {
                return if self.m000() { Err(ILLEGAL) } else { self.bitfield(op) };
            }
            if op & 0x38 == 0 {
                return Err(ILLEGAL);
            }
            let ea = self.alt(op, 2)?;
            let d = self.get(ea, 2)?;
            let flags = self.ccr();
            let v = self.shift(op >> 9 & 3, left, d, 1, 2);
            return self.put_rmw(ea, 2, v, flags);
        }
        let sz = size(op);
        let c = op >> 9 & 7;
        let n = if op & 0x20 != 0 {
            self.d[c as usize] & 63
        } else if c == 0 {
            8
        } else {
            c as u32
        };
        self.cycles += 2;
        let r = (op & 7) as usize;
        let v = self.shift(op >> 3 & 3, left, self.d[r], n, sz);
        self.set_d(r, sz, v);
        Ok(())
    }

    fn bitfield(&mut self, op: u16) -> R<()> {
        let kind = op >> 8 & 7;
        let ext = self.fetch()?;
        let off = if ext & 0x800 != 0 { self.d[(ext >> 6 & 7) as usize] as i32 } else { (ext >> 6 & 31) as i32 };
        let w = if ext & 0x20 != 0 { self.d[(ext & 7) as usize] } else { ext as u32 };
        let w = (w.wrapping_sub(1) & 31) + 1;
        let wmask = if w == 32 { !0u32 } else { (1 << w) - 1 };
        let dn = (ext >> 12 & 7) as usize;
        let (mode, reg) = ((op >> 3 & 7) as u8, (op & 7) as usize);
        self.cycles += 6;
        // Field right-aligned in `field`, plus what is needed to write it back.
        let (field, mem);
        if mode == 0 {
            let o = off as u32 & 31;
            field = self.d[reg].rotate_left(o).rotate_right(32 - w) & wmask;
            mem = None;
        } else {
            if !is_control(mode, reg as u8) || matches!(kind, 2 | 4 | 6 | 7) && !is_alterable(mode, reg as u8) {
                return Err(ILLEGAL);
            }
            let a = self.ea(mode, reg as u8, 1)?.wrapping_add((off >> 3) as u32);
            let bit = off as u32 & 7;
            let bytes = (bit + w).div_ceil(8);
            let mut raw = 0u64;
            for i in 0..bytes {
                raw = raw << 8 | self.read(a.wrapping_add(i), 1)? as u64;
            }
            let sh = bytes * 8 - bit - w;
            field = (raw >> sh) as u32 & wmask;
            mem = Some((a, bytes, raw, sh));
        }
        let new = match kind {
            2 => Some(!field & wmask),
            4 => Some(0),
            6 => Some(wmask),
            7 => Some(self.d[dn] & wmask),
            _ => None,
        };
        if let Some(v) = new {
            match mem {
                None => {
                    let o = off as u32 & 31;
                    let place = |x: u32| x.rotate_left(32 - w).rotate_right(o);
                    self.d[reg] = self.d[reg] & !place(wmask) | place(v);
                }
                Some((a, bytes, raw, sh)) => {
                    let out = raw & !((wmask as u64) << sh) | (v as u64) << sh;
                    for i in 0..bytes {
                        self.write(a.wrapping_add(i), 1, (out >> (8 * (bytes - 1 - i))) as u32 & 0xFF)?;
                    }
                }
            }
        }
        // BFINS sets the flags from the inserted value, the rest from the old one.
        let f = if kind == 7 { self.d[dn] & wmask } else { field };
        self.n = f >> (w - 1) & 1 != 0;
        self.z = f == 0;
        self.v = false;
        self.c = false;
        match kind {
            1 => self.d[dn] = field,
            3 => self.d[dn] = ((field << (32 - w)) as i32 >> (32 - w)) as u32,
            5 => self.d[dn] = (off as u32).wrapping_add(if field == 0 { w } else { field.leading_zeros() - (32 - w) }),
            _ => {}
        }
        Ok(())
    }
}
