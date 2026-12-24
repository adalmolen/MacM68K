//! 6522 versatile interface adapter (VIA1).

pub const IRQ_CA2: u8 = 0x01;
pub const IRQ_CA1: u8 = 0x02;
pub const IRQ_SR: u8 = 0x04;
pub const IRQ_T2: u8 = 0x20;
pub const IRQ_T1: u8 = 0x40;

#[derive(Default)]
pub struct Via {
    pub ora: u8,
    pub orb: u8,
    pub ddra: u8,
    pub ddrb: u8,
    /// Levels driven by the outside world.
    pub ina: u8,
    pub inb: u8,
    pub sr: u8,
    pub acr: u8,
    pub pcr: u8,
    pub ifr: u8,
    pub ier: u8,
    t1_latch: u16,
    /// Time at which timer 1 passes zero.
    t1_end: u64,
    t1_armed: bool,
    t2_latch: u8,
    t2_end: u64,
    t2_armed: bool,
    /// A byte written to the shift register waits for the external clock.
    pub sr_written: bool,
}

impl Via {
    pub fn irq(&self) -> bool {
        self.ifr & self.ier & 0x7F != 0
    }

    pub fn pb(&self) -> u8 {
        self.orb & self.ddrb | self.inb & !self.ddrb
    }

    /// Next moment at which a timer needs attention.
    pub fn next(&self) -> u64 {
        let a = if self.t1_armed { self.t1_end } else { u64::MAX };
        let b = if self.t2_armed { self.t2_end } else { u64::MAX };
        a.min(b)
    }

    pub fn update(&mut self, now: u64) {
        if self.t1_armed && now >= self.t1_end {
            self.ifr |= IRQ_T1;
            if self.acr & 0x40 != 0 {
                let period = self.t1_latch as u64 + 2;
                let n = (now - self.t1_end) / period + 1;
                self.t1_end += n * period;
            } else {
                self.t1_armed = false;
            }
        }
        if self.t2_armed && now >= self.t2_end {
            self.ifr |= IRQ_T2;
            self.t2_armed = false;
        }
    }

    fn t1(&self, now: u64) -> u16 {
        self.t1_end.wrapping_sub(now).wrapping_sub(1) as u16
    }

    fn t2(&self, now: u64) -> u16 {
        self.t2_end.wrapping_sub(now).wrapping_sub(1) as u16
    }

    pub fn read(&mut self, reg: u32, now: u64) -> u8 {
        self.update(now);
        match reg {
            0 => {
                self.ifr &= !0x18;
                self.pb()
            }
            1 | 15 => {
                if reg == 1 {
                    self.ifr &= !(IRQ_CA1 | IRQ_CA2);
                }
                self.ora & self.ddra | self.ina & !self.ddra
            }
            2 => self.ddrb,
            3 => self.ddra,
            4 => {
                self.ifr &= !IRQ_T1;
                self.t1(now) as u8
            }
            5 => (self.t1(now) >> 8) as u8,
            6 => self.t1_latch as u8,
            7 => (self.t1_latch >> 8) as u8,
            8 => {
                self.ifr &= !IRQ_T2;
                self.t2(now) as u8
            }
            9 => (self.t2(now) >> 8) as u8,
            10 => {
                self.ifr &= !IRQ_SR;
                self.sr
            }
            11 => self.acr,
            12 => self.pcr,
            13 => self.ifr & 0x7F | (self.irq() as u8) << 7,
            _ => self.ier | 0x80,
        }
    }

    pub fn write(&mut self, reg: u32, v: u8, now: u64) {
        self.update(now);
        match reg {
            0 => {
                self.ifr &= !0x18;
                self.orb = v;
            }
            1 | 15 => {
                if reg == 1 {
                    self.ifr &= !(IRQ_CA1 | IRQ_CA2);
                }
                self.ora = v;
            }
            2 => self.ddrb = v,
            3 => self.ddra = v,
            4 | 6 => self.t1_latch = self.t1_latch & 0xFF00 | v as u16,
            5 | 7 => {
                self.t1_latch = self.t1_latch & 0xFF | (v as u16) << 8;
                self.ifr &= !IRQ_T1;
                if reg == 5 {
                    self.t1_end = now + self.t1_latch as u64 + 2;
                    self.t1_armed = true;
                }
            }
            8 => self.t2_latch = v,
            9 => {
                self.ifr &= !IRQ_T2;
                self.t2_end = now + ((v as u64) << 8 | self.t2_latch as u64) + 2;
                self.t2_armed = true;
            }
            10 => {
                self.ifr &= !IRQ_SR;
                self.sr = v;
                self.sr_written = true;
            }
            11 => self.acr = v,
            12 => self.pcr = v,
            13 => self.ifr &= !(v & 0x7F),
            _ => {
                if v & 0x80 != 0 {
                    self.ier |= v & 0x7F;
                } else {
                    self.ier &= !v;
                }
            }
        }
    }

    /// Shift register directed outwards (towards the ADB transceiver)?
    pub fn shifting_out(&self) -> bool {
        self.acr & 0x10 != 0
    }
}
