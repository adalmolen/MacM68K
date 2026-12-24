//! The Macintosh IIci: address decoding, device timing and the main loop.

use crate::card::{Card, SLOT};
use crate::cpu::{Bus, BusError, Cpu, Model};
use crate::disk::{self, Drives};
use crate::dev::{VIA_HZ, adb::Adb, asc::Asc, rbv::Rbv, rtc::Rtc, scc::Scc, scsi::Scsi, via, via::Via};

pub const WIDTH: usize = 640;
pub const HEIGHT: usize = 480;
/// Checksum in the first four bytes of the IIci ROM.
pub const ROM_ID: u32 = 0x368C_ADFE;
pub const ROM_SIZE: usize = 0x8_0000;

// The tick interrupt and the sound chip share one 15.6672 MHz crystal, which
// gives exactly 370 samples per tick. Sound drivers rely on that ratio.
/// Period of the 60.147 Hz tick interrupt in VIA ticks.
const TICK: u64 = 13024;
/// Five sound samples take this many VIA ticks (22254.5 Hz).
const FIVE_SAMPLES: u64 = 176;
/// Period of the 66.67 Hz built-in video.
const FRAME: u64 = VIA_HZ * 100 / 6667;
/// Length of the vertical blanking interval.
const BLANK: u64 = FRAME * 45 / 525;

pub struct Hw {
    pub ram: Vec<u8>,
    bank_a: u32,
    bank_b: u32,
    rom: Vec<u8>,
    overlay: bool,
    pub via: Via,
    pub rbv: Rbv,
    pub rtc: Rtc,
    pub adb: Adb,
    pub asc: Asc,
    scc: Scc,
    scsi: Scsi,
    /// Device time in VIA ticks.
    pub now: u64,
    /// Next moment at which `events` has something to do.
    due: u64,
    next_tick: u64,
    next_second: u64,
    next_frame: u64,
    blank_end: u64,
    next_sample: u64,
    sample_frac: u64,
    pub frames: u64,
    pub audio: Vec<[i16; 2]>,
    pub irq: u8,
    pub drives: Drives,
    /// Video card; it takes the place of the built-in video.
    pub card: Option<Card>,
    pub trace: bool,
}

impl Hw {
    fn new(rom: Vec<u8>, ram_mb: u32, card: Option<Card>) -> Self {
        // Memory is split over two banks of four equal SIMMs each.
        let (a, b) = match ram_mb {
            0..=8 => (4, 4),
            9..=20 => (4, 16),
            21..=32 => (16, 16),
            33..=80 => (16, 64),
            _ => (64, 64),
        };
        let mut via = Via::default();
        via.ina = 0xC7; // machine identification of the IIci
        via.inb = 0x09;
        let mut rbv = Rbv::new();
        if card.is_some() {
            rbv.sense = 7; // no monitor on the built-in video
        }
        Hw {
            ram: vec![0; (a + b) << 20],
            bank_a: (a as u32) << 20,
            bank_b: (b as u32) << 20,
            rom,
            overlay: true,
            via,
            rbv,
            rtc: Rtc::new(),
            adb: Adb::new(),
            asc: Asc::new(),
            scc: Scc::default(),
            scsi: Scsi::default(),
            now: 0,
            due: 0,
            next_tick: TICK,
            next_second: VIA_HZ,
            next_frame: FRAME,
            blank_end: u64::MAX,
            next_sample: 0,
            sample_frac: 0,
            frames: 0,
            audio: vec![],
            irq: 0,
            drives: Drives::new(),
            card,
            trace: std::env::var_os("MACM68K_TRACE_IO").is_some(),
        }
    }

    /// Input arrived: let the automatic ADB polling look at it soon.
    pub fn kick_adb(&mut self) {
        self.schedule();
    }

    fn update_irq(&mut self) {
        self.irq = if self.rbv.irq() {
            2
        } else {
            self.via.irq() as u8
        };
    }

    fn schedule(&mut self) {
        self.due = self
            .via
            .next()
            .min(self.adb.due)
            .min(self.next_tick)
            .min(self.next_second)
            .min(self.next_frame)
            .min(self.blank_end)
            .min(self.next_sample);
    }

    #[cold]
    fn events(&mut self) {
        let now = self.now;
        self.via.update(now);
        if now >= self.adb.due {
            self.adb.run(&mut self.via, now);
        }
        while now >= self.next_tick {
            self.next_tick += TICK;
            self.via.ifr |= via::IRQ_CA1;
        }
        while now >= self.next_second {
            self.next_second += VIA_HZ;
            self.rtc.seconds = self.rtc.seconds.wrapping_add(1);
            self.via.ifr |= via::IRQ_CA2;
        }
        while now >= self.next_frame {
            self.next_frame += FRAME;
            self.frames += 1;
            self.rbv.vblank(true);
            if self.card.as_ref().is_some_and(|c| c.interrupts()) {
                self.rbv.slot_irq(SLOT as u8 - 9, true);
            }
            self.blank_end = self.next_frame - FRAME + BLANK;
        }
        if now >= self.blank_end {
            self.blank_end = u64::MAX;
            self.rbv.vblank(false);
        }
        while now >= self.next_sample {
            self.audio.push(self.asc.sample());
            self.sample_frac += FIVE_SAMPLES;
            self.next_sample += self.sample_frac / 5;
            self.sample_frac %= 5;
            if self.asc.irq {
                self.asc.irq = false;
                self.rbv.sound_irq();
            }
        }
        self.update_irq();
        self.schedule();
    }

    /// Interrupt line of the video card.
    pub fn card_irq(&mut self, on: bool) {
        self.rbv.slot_irq(SLOT as u8 - 9, on);
        self.update_irq();
    }

    #[inline]
    pub fn ram_index(&self, a: u32) -> usize {
        if a < 0x0400_0000 {
            (a & (self.bank_a - 1)) as usize
        } else {
            (self.bank_a + (a & (self.bank_b - 1))) as usize
        }
    }

    fn io_read(&mut self, a: u32) -> Result<u8, BusError> {
        let v = match a >> 13 & 0x1F {
            0x00 => {
                let r = a >> 9 & 15;
                let v = self.via.read(r, self.now);
                if r == 0 && self.via.ddrb & 1 == 0 { v & !1 | self.rtc.out as u8 } else { v }
            }
            0x02 => self.scc.read((a >> 1 & 1) as usize, a & 4 != 0),
            0x08 => self.scsi.read(a >> 4),
            0x01 | 0x03 | 0x09 => 0,
            0x0A => self.asc.read(a),
            0x0B => 0x1F, // floppy controller: no drive answers
            0x12 => self.rbv.dac_read(a),
            0x13 => self.rbv.read(a),
            _ => {
                if self.trace {
                    eprintln!("io read {a:08X}: nothing there");
                }
                return Err(BusError);
            }
        };
        self.update_irq();
        self.schedule();
        Ok(v)
    }

    fn io_write(&mut self, a: u32, v: u8) -> Result<(), BusError> {
        match a >> 13 & 0x1F {
            0x00 => {
                let r = a >> 9 & 15;
                self.via.write(r, v, self.now);
                if matches!(r, 0 | 2) {
                    let pb = self.via.pb();
                    self.rtc.lines(pb & 1 != 0, pb & 2 != 0, pb & 4 != 0);
                    self.adb.port_b(pb, self.now);
                }
            }
            0x02 => self.scc.write((a >> 1 & 1) as usize, a & 4 != 0, v),
            0x08 => self.scsi.write(a >> 4, v),
            0x01 | 0x03 | 0x09 | 0x0B => {}
            0x0A => self.asc.write(a, v),
            0x12 => self.rbv.dac_write(a, v),
            0x13 => self.rbv.write(a, v),
            _ => {
                if self.trace {
                    eprintln!("io write {a:08X} = {v:02X}: nothing there");
                }
                return Err(BusError);
            }
        }
        self.update_irq();
        self.schedule();
        Ok(())
    }

    #[cold]
    fn slow_read(&mut self, a: u32, n: u32) -> Result<u32, BusError> {
        let mut v = 0;
        for i in 0..n {
            let a = a.wrapping_add(i);
            let b = match a >> 28 {
                0 if a < 0x0800_0000 => {
                    if self.overlay { self.rom[a as usize & (ROM_SIZE - 1)] } else { self.ram[self.ram_index(a)] }
                }
                4 => {
                    self.overlay = false;
                    self.rom[a as usize & (ROM_SIZE - 1)]
                }
                5 => self.io_read(a)?,
                15 if a >> 24 & 15 == SLOT && self.card.is_some() => self.card.as_ref().unwrap().read(a),
                _ => {
                    if self.trace {
                        eprintln!("read {a:08X}: nothing there");
                    }
                    return Err(BusError);
                }
            };
            v = v << 8 | b as u32;
        }
        Ok(v)
    }

    #[cold]
    fn slow_write(&mut self, a: u32, n: u32, v: u32) -> Result<(), BusError> {
        for i in 0..n {
            let a = a.wrapping_add(i);
            let b = (v >> (8 * (n - 1 - i))) as u8;
            match a >> 28 {
                0 if a < 0x0800_0000 => {
                    let i = self.ram_index(a);
                    self.ram[i] = b;
                }
                4 => {}
                5 => self.io_write(a, b)?,
                15 if a >> 24 & 15 == SLOT && self.card.is_some() => self.card.as_mut().unwrap().write(a, b),
                _ => {
                    if self.trace {
                        eprintln!("write {a:08X} = {b:02X}: nothing there");
                    }
                    return Err(BusError);
                }
            }
        }
        Ok(())
    }

    /// Plain memory of `n` bytes at `a`, if the fast path applies.
    #[inline]
    fn mem(&self, a: u32, n: usize) -> Option<&[u8]> {
        if a < 0x0800_0000 - 4 && !self.overlay {
            let i = self.ram_index(a);
            self.ram.get(i..i + n)
        } else if a >> 28 == 4 && !self.overlay {
            let i = a as usize & (ROM_SIZE - 1);
            self.rom.get(i..i + n)
        } else if a >> 24 == 0xF0 | SLOT {
            let i = a as usize & 0xFF_FFFF;
            self.card.as_ref()?.vram.get(i..i + n)
        } else {
            None
        }
    }

    #[inline]
    fn mem_mut(&mut self, a: u32, n: usize) -> Option<&mut [u8]> {
        if a < 0x0800_0000 - 4 {
            let i = self.ram_index(a);
            self.ram.get_mut(i..i + n)
        } else if a >> 24 == 0xF0 | SLOT {
            let i = a as usize & 0xFF_FFFF;
            self.card.as_mut()?.vram.get_mut(i..i + n)
        } else {
            None
        }
    }
}

impl Bus for Hw {
    #[inline]
    fn read8(&mut self, a: u32) -> Result<u8, BusError> {
        match self.mem(a, 1) {
            Some(m) => Ok(m[0]),
            None => self.slow_read(a, 1).map(|v| v as u8),
        }
    }
    #[inline]
    fn read16(&mut self, a: u32) -> Result<u16, BusError> {
        match self.mem(a, 2) {
            Some(m) => Ok(u16::from_be_bytes([m[0], m[1]])),
            None => self.slow_read(a, 2).map(|v| v as u16),
        }
    }
    #[inline]
    fn read32(&mut self, a: u32) -> Result<u32, BusError> {
        match self.mem(a, 4) {
            Some(m) => Ok(u32::from_be_bytes([m[0], m[1], m[2], m[3]])),
            None => self.slow_read(a, 4),
        }
    }
    #[inline]
    fn write8(&mut self, a: u32, v: u8) -> Result<(), BusError> {
        match self.mem_mut(a, 1) {
            Some(m) => m[0] = v,
            None => return self.slow_write(a, 1, v as u32),
        }
        Ok(())
    }
    #[inline]
    fn write16(&mut self, a: u32, v: u16) -> Result<(), BusError> {
        match self.mem_mut(a, 2) {
            Some(m) => m.copy_from_slice(&v.to_be_bytes()),
            None => return self.slow_write(a, 2, v as u32),
        }
        Ok(())
    }
    #[inline]
    fn write32(&mut self, a: u32, v: u32) -> Result<(), BusError> {
        match self.mem_mut(a, 4) {
            Some(m) => m.copy_from_slice(&v.to_be_bytes()),
            None => return self.slow_write(a, 4, v),
        }
        Ok(())
    }
    fn reset(&mut self) {
        self.drives.machine_reset();
        if let Some(c) = &mut self.card {
            c.reset();
        }
        self.overlay = true;
        self.via.ier = 0;
        self.via.ifr = 0;
        self.via.ddra = 0;
        self.via.ddrb = 0;
        self.via.acr = 0;
        self.asc = Asc::new();
        self.scsi = Scsi::default();
        self.update_irq();
    }
}

/// Is this the ROM that the machine needs?
pub fn check_rom(rom: &[u8]) -> Result<(), String> {
    if rom.len() != ROM_SIZE {
        return Err(format!("The ROM must be 512 KB; this file has {} bytes.", rom.len()));
    }
    let id = u32::from_be_bytes([rom[0], rom[1], rom[2], rom[3]]);
    if id != ROM_ID {
        return Err(format!("This is not the ROM of a Macintosh IIci (ID {id:08X} instead of {ROM_ID:08X})."));
    }
    Ok(())
}

pub struct Mac {
    pub cpu: Cpu<Hw>,
    /// Processor clock in Hz.
    pub clock: u64,
    frac: u64,
}

impl Mac {
    /// `screen` is the size of the picture of the video card; without it the
    /// built-in video is used.
    pub fn new(mut rom: Vec<u8>, ram_mb: u32, screen: Option<(usize, usize)>) -> Result<Self, String> {
        check_rom(&rom)?;
        disk::patch_rom(&mut rom);
        let mut cpu = Cpu::new(Hw::new(rom, ram_mb, screen.map(|(w, h)| Card::new(w, h))), Model::M68030);
        // "WLSC" near the top of memory marks a warm start: the ROM then skips
        // its slow memory test.
        let ram = &mut cpu.bus.ram;
        let at = ram.len() - 0x20;
        ram[at..at + 4].copy_from_slice(b"WLSC");
        cpu.reset();
        Ok(Mac { cpu, clock: 25_000_000, frac: 0 })
    }

    #[inline]
    pub fn step(&mut self) {
        let before = self.cpu.cycles;
        self.cpu.step();
        if self.cpu.service != 0 {
            let n = std::mem::take(&mut self.cpu.service);
            if self.cpu.bus.trace {
                eprintln!("service {n}: d0 {:X} a0 {:X} a1 {:X}", self.cpu.d[0], self.cpu.a[0], self.cpu.a[1]);
            }
            if n < 0x10 {
                self.cpu.disk_service(n);
            } else {
                self.cpu.card_service(n);
            }
        }
        self.frac += (self.cpu.cycles - before) * VIA_HZ;
        if self.frac >= self.clock {
            self.cpu.bus.now += self.frac / self.clock;
            self.frac %= self.clock;
            if self.cpu.bus.now >= self.cpu.bus.due {
                self.cpu.bus.events();
            }
        }
        self.cpu.irq = self.cpu.bus.irq;
    }

    /// Run for the given number of VIA ticks.
    pub fn run(&mut self, ticks: u64) {
        let end = self.cpu.bus.now + ticks;
        while self.cpu.bus.now < end {
            self.step();
        }
    }

    /// Size of the picture in pixels.
    pub fn size(&self) -> (usize, usize) {
        self.cpu.bus.card.as_ref().map_or((WIDTH, HEIGHT), |c| (c.width, c.height))
    }

    /// Bits per pixel.
    pub fn depth(&self) -> u32 {
        let b = &self.cpu.bus;
        b.card.as_ref().map_or(b.rbv.depth(), |c| c.depth())
    }

    /// Put the pointer at an absolute position, the way the mouse interrupt
    /// handler does it, so that it follows the pointer of the host exactly.
    pub fn mouse_to(&mut self, x: i32, y: i32) {
        let (w, h) = self.size();
        let (x, y) = (x.clamp(0, w as i32 - 1) as u32, y.clamp(0, h as i32 - 1) as u32);
        let v = y << 16 | x;
        // MTemp, RawMouse, then CrsrNew := CrsrCouple
        self.poke_low(0x828, v);
        self.poke_low(0x82C, v);
        if let Some(i) = self.low(0x8CE) {
            self.cpu.bus.ram[i] = self.cpu.bus.ram[i + 1];
        }
    }

    /// Index into RAM of a low memory global.
    fn low(&mut self, a: u32) -> Option<usize> {
        let p = self.cpu.peek_addr(a)?;
        (p < 0x0800_0000).then(|| self.cpu.bus.ram_index(p))
    }

    pub fn peek_low(&mut self, a: u32) -> u32 {
        self.low(a).map_or(0, |i| u32::from_be_bytes(self.cpu.bus.ram[i..i + 4].try_into().unwrap()))
    }

    fn poke_low(&mut self, a: u32, v: u32) {
        if let Some(i) = self.low(a) {
            self.cpu.bus.ram[i..i + 4].copy_from_slice(&v.to_be_bytes());
        }
    }

    pub fn screen(&self, out: &mut Vec<u32>) {
        let b = &self.cpu.bus;
        match &b.card {
            Some(c) => c.render(out),
            None => b.rbv.render(&b.ram, WIDTH, HEIGHT, out),
        }
    }
}
