//! Z8530 serial controller. Nothing is connected to either port.

#[derive(Default)]
pub struct Scc {
    ptr: [u8; 2],
    regs: [[u8; 16]; 2],
}

impl Scc {
    /// `ch` 0 = channel B (printer), 1 = channel A (modem).
    pub fn read(&mut self, ch: usize, data: bool) -> u8 {
        if data {
            return 0;
        }
        let r = std::mem::take(&mut self.ptr[ch]);
        match r {
            0 | 4 => 0x54, // transmitter empty; receiver hunting on an idle line
            1 | 5 => 0x07, // all sent
            2 | 6 => if ch == 1 { self.regs[1][2] } else { self.regs[1][2] | 0x06 },
            12 => self.regs[ch][12],
            13 => self.regs[ch][13],
            15 | 11 => self.regs[ch][15],
            _ => 0,
        }
    }

    pub fn write(&mut self, ch: usize, data: bool, v: u8) {
        if data {
            return;
        }
        let r = std::mem::take(&mut self.ptr[ch]) as usize;
        if r == 0 {
            self.ptr[ch] = v & 7 | if v >> 3 & 7 == 1 { 8 } else { 0 };
        } else {
            self.regs[ch][r] = v;
            if r == 2 {
                self.regs[1][2] = v;
            }
        }
    }
}
