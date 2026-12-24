//! Motorola 68030 processor core.
//!
//! The same core can run as a plain 68000 (`Model::M68000`). That mode only
//! exists so that the instruction set can be checked against the 68000
//! single-step test suite; the emulated machine always uses the 68030.

mod exec;
pub mod f80;
pub mod fpmath;
mod fpu;
mod mmu;

pub use fpu::Fpu;
pub use mmu::Mmu;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Model {
    M68000,
    M68030,
}

/// The physical access was not answered by any device.
#[derive(Clone, Copy, Debug)]
pub struct BusError;

/// Physical memory and devices. Word and long accesses may be misaligned.
pub trait Bus {
    fn read8(&mut self, a: u32) -> Result<u8, BusError>;
    fn read16(&mut self, a: u32) -> Result<u16, BusError>;
    fn read32(&mut self, a: u32) -> Result<u32, BusError>;
    fn write8(&mut self, a: u32, v: u8) -> Result<(), BusError>;
    fn write16(&mut self, a: u32, v: u16) -> Result<(), BusError>;
    fn write32(&mut self, a: u32, v: u32) -> Result<(), BusError>;
    /// The RESET instruction pulses the reset line of all devices.
    fn reset(&mut self) {}
}

/// Reason why an instruction did not complete normally.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Exc {
    /// Bus error; details are in `Cpu::fault`.
    Bus,
    /// Address error on an odd program counter (or odd data on a 68000).
    Address,
    /// Exception whose frame holds the address of the instruction itself.
    Fault(u8),
    /// Exception whose frame holds the address of the next instruction.
    Trap(u8),
    /// Like `Trap`, but with the six-word frame (format 2).
    Trap2(u8),
}

pub(crate) type R<T> = Result<T, Exc>;

pub(crate) const ILLEGAL: Exc = Exc::Fault(4);
pub(crate) const PRIVILEGE: Exc = Exc::Fault(8);
pub(crate) const LINE_F: Exc = Exc::Fault(11);

#[derive(Clone, Copy, Default, Debug)]
pub struct Fault {
    pub addr: u32,
    pub write: bool,
    pub size: u8,
    pub fc: u8,
    pub data: u32,
    pub fetch: bool,
}

pub struct Cpu<B: Bus> {
    pub bus: B,
    pub model: Model,
    pub d: [u32; 8],
    /// Address registers; `a[7]` is always the active stack pointer.
    pub a: [u32; 8],
    pub pc: u32,
    /// Inactive stack pointers (the active one lives in `a[7]`).
    pub usp: u32,
    pub isp: u32,
    pub msp: u32,
    pub x: bool,
    pub n: bool,
    pub z: bool,
    pub v: bool,
    pub c: bool,
    pub s: bool,
    pub m: bool,
    /// Trace bits T1 and T0.
    pub trace: u8,
    pub imask: u8,
    pub vbr: u32,
    pub sfc: u8,
    pub dfc: u8,
    pub cacr: u32,
    pub caar: u32,
    pub mmu: Mmu,
    pub fpu: Fpu,
    /// Interrupt level requested by the devices (0 = none).
    pub irq: u8,
    nmi_seen: bool,
    pub stopped: bool,
    /// Double bus fault: only a reset gets the processor going again.
    pub halted: bool,
    /// Elapsed clock cycles (estimated per instruction, not bus-exact).
    pub cycles: u64,
    pub fault: Fault,
    /// Address of the instruction being executed.
    pub ipc: u32,
    /// Bus cycle that a handler already completed in software (RTE with DF
    /// clear in the special status word); it is not run again.
    done: Option<Fault>,
    /// Emulator service requested by an opcode 0x71nn (0 = none).
    pub service: u8,
    /// Flow changed in this instruction (for trace-on-branch).
    pub(crate) jumped: bool,
}

impl<B: Bus> Cpu<B> {
    pub fn new(bus: B, model: Model) -> Self {
        Cpu {
            bus,
            model,
            d: [0; 8],
            a: [0; 8],
            pc: 0,
            usp: 0,
            isp: 0,
            msp: 0,
            x: false,
            n: false,
            z: false,
            v: false,
            c: false,
            s: true,
            m: false,
            trace: 0,
            imask: 7,
            vbr: 0,
            sfc: 0,
            dfc: 0,
            cacr: 0,
            caar: 0,
            mmu: Mmu::new(),
            fpu: Fpu::new(),
            irq: 0,
            nmi_seen: false,
            stopped: false,
            halted: false,
            cycles: 0,
            fault: Fault::default(),
            ipc: 0,
            done: None,
            service: 0,
            jumped: false,
        }
    }

    /// Hardware reset: load the stack pointer and program counter from 0.
    pub fn reset(&mut self) {
        self.s = true;
        self.m = false;
        self.trace = 0;
        self.imask = 7;
        self.vbr = 0;
        self.cacr = 0;
        self.mmu.reset();
        self.fpu.reset();
        self.stopped = false;
        self.halted = false;
        self.done = None;
        match (self.bus.read32(0), self.bus.read32(4)) {
            (Ok(sp), Ok(pc)) => {
                self.a[7] = sp;
                self.pc = pc;
            }
            _ => self.halted = true,
        }
    }

    pub(crate) fn m000(&self) -> bool {
        self.model == Model::M68000
    }

    // ---- status register -------------------------------------------------

    pub fn ccr(&self) -> u8 {
        (self.x as u8) << 4 | (self.n as u8) << 3 | (self.z as u8) << 2 | (self.v as u8) << 1 | self.c as u8
    }

    pub fn set_ccr(&mut self, v: u8) {
        self.x = v & 16 != 0;
        self.n = v & 8 != 0;
        self.z = v & 4 != 0;
        self.v = v & 2 != 0;
        self.c = v & 1 != 0;
    }

    pub fn sr(&self) -> u16 {
        (self.trace as u16) << 14
            | (self.s as u16) << 13
            | (self.m as u16) << 12
            | (self.imask as u16) << 8
            | self.ccr() as u16
    }

    pub fn set_sr(&mut self, v: u16) {
        self.set_mode(v & 0x2000 != 0, v & 0x1000 != 0 && !self.m000());
        self.trace = (v >> 14) as u8 & if self.m000() { 2 } else { 3 };
        self.imask = (v >> 8) as u8 & 7;
        self.set_ccr(v as u8);
    }

    fn set_mode(&mut self, s: bool, m: bool) {
        if s == self.s && m == self.m {
            return;
        }
        match (self.s, self.m) {
            (false, _) => self.usp = self.a[7],
            (true, false) => self.isp = self.a[7],
            (true, true) => self.msp = self.a[7],
        }
        self.s = s;
        self.m = m;
        self.a[7] = match (s, m) {
            (false, _) => self.usp,
            (true, false) => self.isp,
            (true, true) => self.msp,
        };
    }

    // ---- memory ----------------------------------------------------------

    #[inline]
    pub(crate) fn fc_data(&self) -> u8 {
        if self.s { 5 } else { 1 }
    }

    #[cold]
    fn bus_fault(&mut self, addr: u32, size: u8, fc: u8, write: bool, data: u32) -> Exc {
        self.fault = Fault { addr, write, size, fc, data, fetch: false };
        Exc::Bus
    }

    #[inline]
    fn phys(&mut self, addr: u32, size: u8, fc: u8, write: bool, data: u32) -> R<u32> {
        if self.m000() {
            if size > 1 && addr & 1 != 0 {
                self.fault = Fault { addr, write, size, fc, data, fetch: false };
                return Err(Exc::Address);
            }
            return Ok(addr & 0xFF_FFFF);
        }
        if !self.mmu.active {
            return Ok(addr);
        }
        match self.translate(addr, fc, write) {
            Some(p) => Ok(p),
            None => Err(self.bus_fault(addr, size, fc, write, data)),
        }
    }

    /// Does an access of `size` bytes touch two pages with their own mapping?
    #[inline]
    fn splits(&self, addr: u32, size: u32) -> bool {
        self.mmu.active && (addr & self.mmu.offset_mask) + size - 1 > self.mmu.offset_mask
    }

    /// Was this cycle already completed by a bus error handler?
    #[cold]
    fn take_done(&mut self, addr: u32, size: u8, write: bool) -> Option<u32> {
        let d = self.done?;
        if d.addr == addr && d.size == size && d.write == write {
            self.done = None;
            return Some(d.data);
        }
        None
    }

    pub(crate) fn read_fc(&mut self, addr: u32, size: u8, fc: u8) -> R<u32> {
        self.cycles += 3;
        if self.done.is_some() {
            if let Some(v) = self.take_done(addr, size, false) {
                return Ok(v);
            }
        }
        if size > 1 && self.splits(addr, size as u32) {
            let mut v = 0;
            for i in 0..size as u32 {
                let p = self.phys(addr.wrapping_add(i), 1, fc, false, 0)?;
                match self.bus.read8(p) {
                    Ok(b) => v = v << 8 | b as u32,
                    Err(_) => return Err(self.bus_fault(addr.wrapping_add(i), 1, fc, false, 0)),
                }
            }
            return Ok(v);
        }
        let p = self.phys(addr, size, fc, false, 0)?;
        let r = match size {
            1 => self.bus.read8(p).map(|v| v as u32),
            2 => self.bus.read16(p).map(|v| v as u32),
            _ => self.bus.read32(p),
        };
        match r {
            Ok(v) => Ok(v),
            Err(_) => Err(self.bus_fault(addr, size, fc, false, 0)),
        }
    }

    pub(crate) fn write_fc(&mut self, addr: u32, size: u8, fc: u8, v: u32) -> R<()> {
        self.cycles += 3;
        if self.done.is_some() && self.take_done(addr, size, true).is_some() {
            return Ok(());
        }
        if size > 1 && self.splits(addr, size as u32) {
            // Translate both ends first, so that a fault leaves memory alone.
            self.phys(addr, 1, fc, true, v)?;
            self.phys(addr.wrapping_add(size as u32 - 1), 1, fc, true, v)?;
            for i in 0..size as u32 {
                let b = (v >> (8 * (size as u32 - 1 - i))) as u8;
                let p = self.phys(addr.wrapping_add(i), 1, fc, true, b as u32)?;
                if self.bus.write8(p, b).is_err() {
                    return Err(self.bus_fault(addr.wrapping_add(i), 1, fc, true, b as u32));
                }
            }
            return Ok(());
        }
        let p = self.phys(addr, size, fc, true, v)?;
        let r = match size {
            1 => self.bus.write8(p, v as u8),
            2 => self.bus.write16(p, v as u16),
            _ => self.bus.write32(p, v),
        };
        match r {
            Ok(()) => Ok(()),
            Err(_) => Err(self.bus_fault(addr, size, fc, true, v)),
        }
    }

    #[inline]
    pub(crate) fn read(&mut self, addr: u32, size: u8) -> R<u32> {
        self.read_fc(addr, size, self.fc_data())
    }

    #[inline]
    pub(crate) fn write(&mut self, addr: u32, size: u8, v: u32) -> R<()> {
        self.write_fc(addr, size, self.fc_data(), v)
    }

    /// Next instruction word.
    #[inline]
    pub(crate) fn fetch(&mut self) -> R<u16> {
        let pc = self.pc;
        let fc = if self.s { 6 } else { 2 };
        if pc & 1 != 0 {
            self.fault = Fault { addr: pc, write: false, size: 2, fc, data: 0, fetch: true };
            return Err(Exc::Address);
        }
        let r = match self.phys(pc, 2, fc, false, 0) {
            Ok(p) => self.bus.read16(p).map_err(|_| Exc::Bus),
            Err(e) => Err(e),
        };
        match r {
            Ok(v) => {
                self.pc = pc.wrapping_add(2);
                Ok(v)
            }
            Err(_) => {
                self.fault = Fault { addr: pc, write: false, size: 2, fc, data: 0, fetch: true };
                Err(Exc::Bus)
            }
        }
    }

    #[inline]
    pub(crate) fn fetch32(&mut self) -> R<u32> {
        let h = self.fetch()? as u32;
        Ok(h << 16 | self.fetch()? as u32)
    }

    pub(crate) fn push32(&mut self, v: u32) -> R<()> {
        let sp = self.a[7].wrapping_sub(4);
        self.write(sp, 4, v)?;
        self.a[7] = sp;
        Ok(())
    }

    pub(crate) fn push16(&mut self, v: u16) -> R<()> {
        let sp = self.a[7].wrapping_sub(2);
        self.write(sp, 2, v as u32)?;
        self.a[7] = sp;
        Ok(())
    }

    pub(crate) fn pop32(&mut self) -> R<u32> {
        let v = self.read(self.a[7], 4)?;
        self.a[7] = self.a[7].wrapping_add(4);
        Ok(v)
    }

    pub(crate) fn pop16(&mut self) -> R<u16> {
        let v = self.read(self.a[7], 2)?;
        self.a[7] = self.a[7].wrapping_add(2);
        Ok(v as u16)
    }

    /// Physical address behind a logical one, without side effects.
    pub fn peek_addr(&mut self, addr: u32) -> Option<u32> {
        if self.mmu.tc & 0x8000_0000 == 0 {
            return Some(addr);
        }
        let w = self.walk(addr, 5, false, 7, false);
        (w.status & 0x8400 == 0).then_some(w.phys)
    }

    // ---- exceptions ------------------------------------------------------

    fn vector(&mut self, vec: u8) -> R<()> {
        let base = if self.m000() { 0 } else { self.vbr };
        self.pc = self.read(base.wrapping_add(vec as u32 * 4), 4)?;
        self.jumped = true;
        Ok(())
    }

    fn enter(&mut self, vec: u8, e: Exc, sr: u16) -> R<()> {
        let off = vec as u16 * 4;
        if self.m000() {
            let pc = if matches!(e, Exc::Fault(_)) { self.ipc } else { self.pc };
            self.push32(pc)?;
            self.push16(sr)?;
            return self.vector(vec);
        }
        match e {
            Exc::Fault(_) => {
                self.push16(off)?;
                self.push32(self.ipc)?;
            }
            Exc::Trap(_) => {
                self.push16(off)?;
                self.push32(self.pc)?;
            }
            Exc::Trap2(_) => {
                self.push32(self.ipc)?;
                self.push16(0x2000 | off)?;
                self.push32(self.pc)?;
            }
            Exc::Address | Exc::Bus => {
                // Long bus cycle fault frame (format B, 46 words).
                let f = self.fault;
                let sz = match f.size {
                    1 => 1u16,
                    2 => 2,
                    _ => 0,
                };
                let ssw = if f.fetch {
                    0x5000 | 0x40 | f.fc as u16
                } else {
                    0x100 | (!f.write as u16) << 6 | sz << 4 | f.fc as u16
                };
                let sp = self.a[7].wrapping_sub(0x5C);
                for i in 0..23 {
                    let v = match i {
                        2 => ssw as u32,                      // 08: internal, 0A: SSW
                        4 => f.addr,                          // 10: data fault address
                        5 => (!f.fetch as u32) * 0x4446_0000, // 14: our own marker
                        6 => f.data,                          // 18: data output buffer
                        9 if f.fetch => f.addr,               // 24: stage B address
                        _ => 0,
                    };
                    if i >= 2 {
                        self.write(sp.wrapping_add(i * 4), 4, v)?;
                    }
                }
                self.write(sp.wrapping_add(6), 2, 0xB000 | off as u32)?;
                self.write(sp.wrapping_add(2), 4, self.ipc)?;
                self.a[7] = sp.wrapping_add(2);
            }
        }
        self.push16(sr)?;
        self.vector(vec)
    }

    pub(crate) fn exception(&mut self, e: Exc) {
        let vec = match e {
            Exc::Bus => 2,
            Exc::Address => 3,
            Exc::Fault(v) | Exc::Trap(v) | Exc::Trap2(v) => v,
        };
        let sr = self.sr();
        self.trace = 0;
        self.set_mode(true, self.m);
        self.stopped = false;
        self.cycles += 20;
        // The frame push of an odd-PC fault must not look at stale state.
        self.done = None;
        if let Err(e2) = self.enter(vec, e, sr) {
            // A fault while stacking a bus or address error stops the processor.
            if matches!(e, Exc::Bus | Exc::Address) || self.enter(if e2 == Exc::Bus { 2 } else { 3 }, e2, sr).is_err() {
                self.halted = true;
            }
        }
    }

    fn interrupt(&mut self, level: u8) {
        let sr = self.sr();
        self.stopped = false;
        self.trace = 0;
        self.set_mode(true, self.m);
        self.ipc = self.pc;
        self.imask = level;
        self.cycles += 26;
        let vec = 24 + level;
        let r = (|| {
            if self.m {
                // Frame on the master stack, throwaway frame on the interrupt stack.
                let pc = self.pc;
                self.push16(vec as u16 * 4)?;
                self.push32(pc)?;
                self.push16(sr)?;
                self.set_mode(true, false);
                self.push16(0x1000 | vec as u16 * 4)?;
                self.push32(pc)?;
                self.push16(sr | 0x2000)?;
                self.vector(vec)
            } else {
                self.enter(vec, Exc::Trap(vec), sr)
            }
        })();
        if let Err(e) = r {
            self.exception(e);
        }
    }

    pub(crate) fn rte(&mut self) -> R<()> {
        if self.m000() {
            let sr = self.pop16()?;
            self.pc = self.pop32()?;
            self.set_sr(sr);
            return Ok(());
        }
        loop {
            let sp = self.a[7];
            let sr = self.read(sp, 2)? as u16;
            let pc = self.read(sp.wrapping_add(2), 4)?;
            let fmt = self.read(sp.wrapping_add(6), 2)? >> 12;
            let len = match fmt {
                0 | 1 => 8,
                2 => 12,
                9 => 20,
                0xA => 0x20,
                0xB => 0x5C,
                _ => return Err(Exc::Fault(14)),
            };
            if fmt >= 0xA {
                let ssw = self.read(sp.wrapping_add(0xA), 2)?;
                let marker = self.read(sp.wrapping_add(0x14), 2)?;
                if marker == 0x4446 && ssw & 0x100 == 0 {
                    // The handler completed the data cycle itself.
                    let write = ssw & 0x40 == 0;
                    let addr = self.read(sp.wrapping_add(0x10), 4)?;
                    let data = if fmt == 0xB { self.read(sp.wrapping_add(0x2C), 4)? } else { 0 };
                    let size = match ssw >> 4 & 3 {
                        1 => 1,
                        2 => 2,
                        _ => 4,
                    };
                    self.done = Some(Fault { addr, write, size, fc: 0, data, fetch: false });
                }
            }
            self.a[7] = sp.wrapping_add(len);
            self.set_sr(sr);
            if fmt != 1 {
                self.pc = pc;
                self.jumped = true;
                return Ok(());
            }
        }
    }

    // ---- execution -------------------------------------------------------

    /// Execute one instruction (or take one interrupt).
    pub fn step(&mut self) {
        if self.halted {
            self.cycles += 4;
            return;
        }
        if self.irq != 0 {
            if self.irq == 7 {
                if !self.nmi_seen {
                    self.nmi_seen = true;
                    return self.interrupt(7);
                }
            } else {
                self.nmi_seen = false;
                if self.irq > self.imask {
                    return self.interrupt(self.irq);
                }
            }
        } else {
            self.nmi_seen = false;
        }
        if self.stopped {
            self.cycles += 4;
            return;
        }
        self.ipc = self.pc;
        self.jumped = false;
        let regs = self.a;
        let trace = self.trace;
        self.cycles += 2;
        let r = match self.fetch() {
            Ok(op) => self.execute(op),
            Err(e) => Err(e),
        };
        if let Err(e) = r {
            // Faulting instructions are restarted from the beginning.
            if matches!(e, Exc::Bus | Exc::Address | Exc::Fault(_)) {
                self.a = regs;
            }
            self.exception(e);
        }
        if trace != 0 && (trace & 2 != 0 || self.jumped) && !matches!(r, Err(Exc::Bus | Exc::Address | Exc::Fault(_))) {
            self.exception(Exc::Trap2(9));
        }
    }

    /// Run until at least `n` more clock cycles have passed.
    pub fn run(&mut self, n: u64) {
        let end = self.cycles + n;
        while self.cycles < end {
            self.step();
        }
    }
}
