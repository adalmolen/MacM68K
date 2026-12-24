//! 68030 on-chip memory management unit: transparent translation registers,
//! table walks and the F-line instructions that control them.

use super::*;

const ATC_SIZE: usize = 1024;

/// One cached translation. The tag holds the page address (low byte zero in
/// every page size), the function code, the write flag and a valid bit.
#[derive(Clone, Copy)]
struct Atc {
    tag: u32,
    phys: u32,
}

pub struct Mmu {
    pub tc: u32,
    pub srp: u64,
    pub crp: u64,
    pub tt0: u32,
    pub tt1: u32,
    pub sr: u16,
    /// Any kind of translation is switched on.
    pub active: bool,
    pub(super) offset_mask: u32,
    page_shift: u32,
    atc: Box<[Atc; ATC_SIZE]>,
}

pub(super) struct Walk {
    pub phys: u32,
    /// MMUSR layout: B L S - W I M - - T - - - N N N.
    pub status: u16,
    /// Physical address of the last descriptor read.
    pub desc: u32,
}

const ST_BUS: u16 = 0x8000;
const ST_LIMIT: u16 = 0x4000;
const ST_SUPER: u16 = 0x2000;
const ST_WP: u16 = 0x0800;
const ST_INVALID: u16 = 0x0400;
const ST_MODIFIED: u16 = 0x0200;
const ST_TRANSPARENT: u16 = 0x0040;

impl Default for Mmu {
    fn default() -> Self {
        Self::new()
    }
}

impl Mmu {
    pub fn new() -> Self {
        Mmu {
            tc: 0,
            srp: 0,
            crp: 0,
            tt0: 0,
            tt1: 0,
            sr: 0,
            active: false,
            offset_mask: 0xFFF,
            page_shift: 12,
            atc: Box::new([Atc { tag: 0, phys: 0 }; ATC_SIZE]),
        }
    }

    pub fn reset(&mut self) {
        self.tc &= 0x7FFF_FFFF;
        self.tt0 &= !0x8000;
        self.tt1 &= !0x8000;
        self.update();
    }

    /// Call after every change of a control register.
    fn update(&mut self) {
        let on = self.tc & 0x8000_0000 != 0;
        self.active = on || (self.tt0 | self.tt1) & 0x8000 != 0;
        self.page_shift = if on { (self.tc >> 20 & 15).max(8) } else { 12 };
        self.offset_mask = (1 << self.page_shift) - 1;
        self.flush();
    }

    pub fn flush(&mut self) {
        self.atc.fill(Atc { tag: 0, phys: 0 });
    }

    fn transparent(&self, addr: u32, fc: u8, write: bool) -> bool {
        [self.tt0, self.tt1].iter().any(|&tt| {
            tt & 0x8000 != 0
                && ((addr >> 24) ^ (tt >> 24)) & !(tt >> 16) & 0xFF == 0
                && (fc as u32 ^ tt >> 4) & !tt & 7 == 0
                && (tt & 0x100 != 0 || (tt & 0x200 != 0) == !write)
        })
    }
}

impl<B: Bus> Cpu<B> {
    #[inline]
    pub(super) fn translate(&mut self, addr: u32, fc: u8, write: bool) -> Option<u32> {
        let m = &self.mmu;
        let page = addr & !m.offset_mask;
        let tag = page | (fc as u32) << 2 | (write as u32) << 1 | 1;
        let e = m.atc[Self::atc_index(page, m.page_shift, fc, write)];
        if e.tag == tag {
            return Some(e.phys | addr & m.offset_mask);
        }
        self.translate_slow(addr, fc, write)
    }

    #[inline]
    fn atc_index(page: u32, shift: u32, fc: u8, write: bool) -> usize {
        ((page >> shift) ^ (fc as u32 & 4) << 6 ^ (fc as u32 & 2) << 6 ^ (write as u32) << 9) as usize % ATC_SIZE
    }

    #[cold]
    fn translate_slow(&mut self, addr: u32, fc: u8, write: bool) -> Option<u32> {
        let phys = if fc == 7 || self.mmu.transparent(addr, fc, write) || self.mmu.tc & 0x8000_0000 == 0 {
            addr
        } else {
            self.cycles += 20;
            let w = self.walk(addr, fc, write, 7, true);
            let bad = ST_BUS | ST_LIMIT | ST_SUPER | ST_INVALID | if write { ST_WP } else { 0 };
            if w.status & bad != 0 {
                return None;
            }
            w.phys
        };
        let m = &mut self.mmu;
        let page = addr & !m.offset_mask;
        let i = Self::atc_index(page, m.page_shift, fc, write);
        m.atc[i] = Atc { tag: page | (fc as u32) << 2 | (write as u32) << 1 | 1, phys: phys & !m.offset_mask };
        Some(phys)
    }

    /// Walk the translation tables. `update` sets the used and modified bits.
    pub(super) fn walk(&mut self, addr: u32, fc: u8, write: bool, max_level: u16, update: bool) -> Walk {
        let tc = self.mmu.tc;
        let sup = fc & 4 != 0;
        let root = if tc & 0x0200_0000 != 0 && sup { self.mmu.srp } else { self.mmu.crp };
        let mut w = Walk { phys: 0, status: 0, desc: 0 };
        let mut left = 32 - (tc >> 16 & 15);
        // Index widths: function code level first, then TIA to TID.
        let mut widths = [0u32; 5];
        let mut n = 0;
        if tc & 0x0100_0000 != 0 {
            widths[0] = 3;
            n = 1;
        }
        let fcl = n == 1;
        for sh in [12, 8, 4, 0] {
            let ti = tc >> sh & 15;
            if ti == 0 {
                break;
            }
            widths[n] = ti;
            n += 1;
        }
        let mut upper = (root >> 32) as u32;
        let mut table = root as u32 & !0xF;
        let mut dt = upper & 3;
        let mut long = true; // the root pointer has a limit field
        let mut level = 0u16;
        let mut i = 0;
        if dt == 1 {
            w.phys = (root as u32 & !0xFF).wrapping_add(addr);
            return w;
        }
        loop {
            if dt == 0 {
                w.status |= ST_INVALID;
                return w;
            }
            if level >= max_level {
                return w;
            }
            let size = if dt == 3 { 8 } else { 4 };
            let indirect = i >= n;
            let at = if indirect {
                table
            } else {
                let idx = if i == 0 && fcl {
                    fc as u32
                } else {
                    left = left.saturating_sub(widths[i]);
                    addr.checked_shr(left).unwrap_or(0) & ((1 << widths[i]) - 1)
                };
                // The function code level is not limit checked.
                if long && !(i == 0 && fcl) {
                    let lim = upper >> 16 & 0x7FFF;
                    let lower = upper & 0x8000_0000 != 0;
                    if (lower && idx < lim) || (!lower && idx > lim) {
                        w.status |= ST_LIMIT | ST_INVALID;
                        return w;
                    }
                }
                table.wrapping_add(idx * size)
            };
            i += 1;
            w.desc = at;
            level += 1;
            w.status = w.status & !7 | level;
            let Ok(d) = self.bus.read32(at) else {
                w.status |= ST_BUS | ST_INVALID;
                return w;
            };
            let low = if size == 8 {
                match self.bus.read32(at.wrapping_add(4)) {
                    Ok(v) => v,
                    Err(_) => {
                        w.status |= ST_BUS | ST_INVALID;
                        return w;
                    }
                }
            } else {
                d
            };
            dt = d & 3;
            if dt == 0 || (indirect && dt != 1) {
                w.status |= ST_INVALID;
                return w;
            }
            let last = i >= n && dt != 1; // an indirect descriptor: only an address
            if !last {
                if size == 8 && d & 0x100 != 0 && !sup {
                    w.status |= ST_SUPER;
                }
                if d & 4 != 0 {
                    w.status |= ST_WP;
                }
                let mut nd = d | 8;
                if dt == 1 {
                    if write && w.status & (ST_WP | ST_SUPER) == 0 {
                        nd |= 0x10;
                    }
                    let seen = if update { nd } else { d };
                    if seen & 0x10 != 0 {
                        w.status |= ST_MODIFIED;
                    }
                }
                if update && nd != d {
                    let _ = self.bus.write32(at, nd);
                }
            }
            if dt == 1 {
                let rest = if left >= 32 { addr } else { addr & ((1 << left) - 1) };
                w.phys = (low & !0xFF).wrapping_add(rest);
                return w;
            }
            upper = d;
            long = size == 8;
            table = if last { low & !3 } else { low & !0xF };
        }
    }

    fn mmu_fc(&mut self, f: u16) -> R<u8> {
        match f & 0x1F {
            0 => Ok(self.sfc),
            1 => Ok(self.dfc),
            f if f & 0x18 == 8 => Ok(self.d[f as usize & 7] as u8 & 7),
            f if f & 0x18 == 0x10 => Ok(f as u8 & 7),
            _ => Err(LINE_F),
        }
    }

    /// F-line instructions with coprocessor id 0.
    pub(super) fn mmu_op(&mut self, op: u16) -> R<()> {
        if !self.s {
            return Err(PRIVILEGE);
        }
        if op & 0x1C0 != 0 {
            return Err(LINE_F);
        }
        let ext = self.fetch()?;
        let (mode, reg) = ((op >> 3 & 7) as u8, (op & 7) as u8);
        let control = matches!(mode, 2 | 5 | 6) || mode == 7 && reg < 2;
        let to_mem = ext & 0x200 != 0;
        match ext >> 13 {
            0 | 2 | 3 => {
                if !control {
                    return Err(LINE_F);
                }
                let ea = self.ea(mode, reg, 4)?;
                let flush = ext & 0x100 == 0;
                match (ext >> 13, ext >> 10 & 7) {
                    (0, r @ (2 | 3)) => {
                        if to_mem {
                            let v = if r == 2 { self.mmu.tt0 } else { self.mmu.tt1 };
                            self.write(ea, 4, v)?;
                        } else {
                            let v = self.read(ea, 4)?;
                            *(if r == 2 { &mut self.mmu.tt0 } else { &mut self.mmu.tt1 }) = v;
                            self.mmu.update();
                        }
                    }
                    (2, 0) => {
                        if to_mem {
                            self.write(ea, 4, self.mmu.tc)?;
                        } else {
                            let v = self.read(ea, 4)?;
                            let bits = (v >> 20 & 15) + (v >> 16 & 15);
                            let mut sum = bits;
                            for sh in [12, 8, 4, 0] {
                                if v >> sh & 15 == 0 {
                                    break;
                                }
                                sum += v >> sh & 15;
                            }
                            if v & 0x8000_0000 != 0 && (sum != 32 || v >> 20 & 15 < 8) {
                                self.mmu.tc = v & 0x7FFF_FFFF;
                                self.mmu.update();
                                return Err(Exc::Trap2(56)); // MMU configuration error
                            }
                            self.mmu.tc = v;
                            self.mmu.update();
                        }
                    }
                    (2, r @ (2 | 3)) => {
                        if to_mem {
                            let v = if r == 2 { self.mmu.srp } else { self.mmu.crp };
                            self.write(ea, 4, (v >> 32) as u32)?;
                            self.write(ea.wrapping_add(4), 4, v as u32)?;
                        } else {
                            let v = (self.read(ea, 4)? as u64) << 32 | self.read(ea.wrapping_add(4), 4)? as u64;
                            if v >> 32 & 3 == 0 {
                                return Err(Exc::Trap2(56));
                            }
                            *(if r == 2 { &mut self.mmu.srp } else { &mut self.mmu.crp }) = v;
                            if flush {
                                self.mmu.flush();
                            }
                        }
                    }
                    (3, 0) => {
                        if to_mem {
                            self.write(ea, 2, self.mmu.sr as u32)?;
                        } else {
                            self.mmu.sr = self.read(ea, 2)? as u16;
                        }
                    }
                    _ => return Err(LINE_F),
                }
            }
            1 => match ext >> 10 & 7 {
                0 => {
                    // PLOAD
                    let fc = self.mmu_fc(ext)?;
                    if !control {
                        return Err(LINE_F);
                    }
                    let ea = self.ea(mode, reg, 4)?;
                    self.mmu.flush();
                    self.walk(ea, fc, !to_mem, 7, true);
                }
                1 | 4 | 6 => {
                    // PFLUSH: dropping every entry is always allowed.
                    if ext >> 10 & 7 == 6 {
                        if !control {
                            return Err(LINE_F);
                        }
                        self.ea(mode, reg, 4)?;
                    }
                    self.mmu.flush();
                }
                _ => return Err(LINE_F),
            },
            4 => {
                // PTEST
                let fc = self.mmu_fc(ext)?;
                if !control {
                    return Err(LINE_F);
                }
                let ea = self.ea(mode, reg, 4)?;
                let level = ext >> 10 & 7;
                let write = !to_mem;
                if level == 0 {
                    self.mmu.sr = if self.mmu.transparent(ea, fc, write) {
                        ST_TRANSPARENT
                    } else {
                        // The translation cache holds whatever a walk would find.
                        self.walk(ea, fc, write, 7, false).status & !(ST_LIMIT | ST_SUPER | 7)
                    };
                } else {
                    let w = self.walk(ea, fc, write, level, false);
                    self.mmu.sr = w.status;
                    if ext & 0x100 != 0 {
                        self.a[(ext >> 5 & 7) as usize] = w.desc;
                    }
                }
            }
            _ => return Err(LINE_F),
        }
        Ok(())
    }
}
