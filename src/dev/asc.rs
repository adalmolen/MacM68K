//! Apple Sound Chip: two 1 KB sample FIFOs or four wavetable voices.

use std::collections::VecDeque;

/// Output rate of the chip in samples per second (22254.5).
pub const RATE: u32 = 22255;

pub struct Asc {
    fifo: [VecDeque<u8>; 2],
    /// Wavetable view of the same memory: four voices of 512 bytes.
    wave: Box<[u8; 0x800]>,
    regs: [u8; 0x40],
    phase: [u32; 4],
    incr: [u32; 4],
    status: u8,
    pub irq: bool,
    last: [u8; 2],
}

impl Asc {
    pub fn new() -> Self {
        Asc {
            fifo: Default::default(),
            wave: Box::new([0; 0x800]),
            regs: [0; 0x40],
            phase: [0; 4],
            incr: [0; 4],
            status: 0,
            irq: false,
            last: [0x80; 2],
        }
    }

    fn mode(&self) -> u8 {
        self.regs[1] & 3
    }

    pub fn read(&mut self, a: u32) -> u8 {
        let a = (a & 0xFFF) as usize;
        if a < 0x800 {
            return self.wave[a];
        }
        match a - 0x800 {
            0 => 0, // chip version of the original ASC
            4 => {
                self.irq = false;
                std::mem::take(&mut self.status)
            }
            r @ 0x10..=0x2F => {
                let (v, sh) = (((r - 0x10) / 8), 24 - 8 * (r & 3));
                let w = if r & 4 == 0 { self.phase[v] } else { self.incr[v] };
                (w >> sh) as u8
            }
            r if r < 0x40 => self.regs[r],
            _ => 0,
        }
    }

    pub fn write(&mut self, a: u32, v: u8) {
        let a = (a & 0xFFF) as usize;
        if a < 0x800 {
            self.wave[a] = v;
            if self.mode() == 1 {
                let f = a >> 10;
                if self.fifo[f].len() < 0x400 {
                    self.fifo[f].push_back(v);
                }
                if self.fifo[f].len() >= 0x400 {
                    self.status |= 2 << (2 * f);
                }
                if self.fifo[f].len() > 0x200 {
                    self.status &= !(1 << (2 * f));
                }
            }
            return;
        }
        match a - 0x800 {
            0 => {}
            1 => {
                if (v ^ self.regs[1]) & 3 != 0 {
                    self.clear();
                }
                self.regs[1] = v;
            }
            3 => {
                if v & 0x80 != 0 {
                    self.clear();
                }
                self.regs[3] = v;
            }
            4 => {}
            r @ 0x10..=0x2F => {
                let (n, sh) = (((r - 0x10) / 8), 24 - 8 * (r & 3));
                let w = if r & 4 == 0 { &mut self.phase[n] } else { &mut self.incr[n] };
                *w = (*w & !(0xFF << sh) | (v as u32) << sh) & 0xFF_FFFF;
            }
            r if r < 0x40 => self.regs[r] = v,
            _ => {}
        }
    }

    fn clear(&mut self) {
        self.fifo.iter_mut().for_each(|f| f.clear());
        self.status = 0;
        self.irq = false;
    }

    /// Produce one stereo sample.
    pub fn sample(&mut self) -> [i16; 2] {
        let vol = (self.regs[6] >> 5) as i32;
        match self.mode() {
            1 => {
                let stereo = self.regs[2] & 2 != 0;
                for f in 0..2 {
                    if let Some(s) = self.fifo[f].pop_front() {
                        self.last[f] = s;
                        let n = self.fifo[f].len();
                        if n == 0x1FF {
                            self.status |= 1 << (2 * f);
                            self.irq = true;
                        } else if n == 0 {
                            self.status |= 2 << (2 * f);
                            self.irq = true;
                        }
                    } else {
                        self.last[f] = 0x80;
                    }
                }
                let (l, r) = (self.last[0], if stereo { self.last[1] } else { self.last[0] });
                [l, r].map(|s| ((s as i32 - 0x80) * 256 * vol / 7) as i16)
            }
            2 => {
                let mut sum = 0;
                for v in 0..4 {
                    self.phase[v] = self.phase[v].wrapping_add(self.incr[v]) & 0xFF_FFFF;
                    sum += self.wave[v * 0x200 + (self.phase[v] >> 15) as usize] as i32 - 0x80;
                }
                [(sum * 64 * vol / 7) as i16; 2]
            }
            _ => [0; 2],
        }
    }
}

impl Default for Asc {
    fn default() -> Self {
        Self::new()
    }
}
