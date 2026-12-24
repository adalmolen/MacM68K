//! RBV: RAM based video, the second "VIA" and the colour lookup table.

pub struct Rbv {
    data_b: u8,
    exp: u8,
    /// Slot interrupt lines, active low; bit 6 is the built-in video.
    slots: u8,
    ifr: u8,
    ier: u8,
    slot_enable: u8,
    pub monitor: u8,
    chip_test: u8,
    /// Monitor sense code (6 = 13" 640x480 RGB).
    pub sense: u8,
    pub clut: [u32; 256],
    clut_addr: u8,
    clut_phase: u8,
    clut_tmp: [u8; 3],
    pub clut_ctl: u8,
    pub power_off: bool,
}

impl Rbv {
    pub fn new() -> Self {
        Rbv {
            data_b: 0xFF,
            exp: 0,
            slots: 0x7F,
            ifr: 0,
            ier: 0,
            slot_enable: 0,
            monitor: 0,
            chip_test: 0,
            sense: 6,
            clut: std::array::from_fn(|i| (255 - i as u32) * 0x01_0101),
            clut_addr: 0,
            clut_phase: 0,
            clut_tmp: [0; 3],
            clut_ctl: 0,
            power_off: false,
        }
    }

    pub fn irq(&self) -> bool {
        self.flags() & self.ier & 0x7F != 0
    }

    fn flags(&self) -> u8 {
        let slot = !self.slots & self.slot_enable & 0x7F != 0;
        self.ifr | (slot as u8) << 1
    }

    /// Start or end of the vertical blanking interval of the built-in video.
    /// The interrupt line stays active until the end or an acknowledge.
    pub fn vblank(&mut self, on: bool) {
        self.slots = self.slots & !0x40 | (!on as u8) << 6;
    }

    /// Interrupt line of NuBus slot 9 + n.
    pub fn slot_irq(&mut self, n: u8, on: bool) {
        if on {
            self.slots &= !(1 << n);
        } else {
            self.slots |= 1 << n;
        }
    }

    pub fn sound_irq(&mut self) {
        self.ifr |= 0x10;
    }

    pub fn read(&mut self, a: u32) -> u8 {
        let reg = if a & 0x1FFF < 0x100 {
            a & 0x1F
        } else {
            match a >> 9 & 15 {
                0 => 0,
                13 => 3,
                14 => 0x13,
                _ => 1,
            }
        };
        match reg {
            0x00 => self.data_b,
            0x01 => self.exp,
            0x02 => self.slots,
            0x03 => self.flags() | (self.irq() as u8) << 7,
            0x10 => self.monitor & !0x38 | self.sense << 3,
            0x11 => self.chip_test,
            0x12 => self.slot_enable,
            0x13 => self.ier,
            _ => 0,
        }
    }

    pub fn write(&mut self, a: u32, v: u8) {
        let reg = if a & 0x1FFF < 0x100 {
            a & 0x1F
        } else {
            match a >> 9 & 15 {
                0 => 0,
                13 => 3,
                14 => 0x13,
                _ => 0x1F,
            }
        };
        let set = |r: &mut u8| {
            if v & 0x80 != 0 {
                *r |= v & 0x7F;
            } else {
                *r &= !v;
            }
        };
        match reg {
            0x00 => {
                self.data_b = v;
                if v & 0x04 == 0 {
                    self.power_off = true;
                }
            }
            0x01 => self.exp = v,
            0x02 => self.slots |= v & 0x40,
            // Writing ones clears flags, as on a 6522.
            0x03 => self.ifr &= !(v & 0x7F),
            0x10 => self.monitor = v,
            0x11 => self.chip_test = v,
            0x12 => set(&mut self.slot_enable),
            0x13 => set(&mut self.ier),
            _ => {}
        }
    }

    // Colour lookup table: address, data, control.

    pub fn dac_read(&mut self, a: u32) -> u8 {
        match a & 0x1F {
            0 => self.clut_addr,
            4 | 1 | 5 => {
                let c = self.clut[self.clut_addr as usize];
                let v = (c >> (16 - 8 * self.clut_phase)) as u8;
                self.step();
                v
            }
            _ => self.clut_ctl,
        }
    }

    fn step(&mut self) {
        self.clut_phase += 1;
        if self.clut_phase == 3 {
            self.clut_phase = 0;
            self.clut_addr = self.clut_addr.wrapping_add(1);
        }
    }

    pub fn dac_write(&mut self, a: u32, v: u8) {
        match a & 0x1F {
            0 => {
                self.clut_addr = v;
                self.clut_phase = 0;
            }
            1 | 4 | 5 => {
                self.clut_tmp[self.clut_phase as usize] = v;
                if self.clut_phase == 2 {
                    let [r, g, b] = self.clut_tmp.map(|c| c as u32);
                    self.clut[self.clut_addr as usize] = r << 16 | g << 8 | b;
                }
                self.step();
            }
            _ => self.clut_ctl = v,
        }
    }

    /// Bits per pixel of the built-in video.
    pub fn depth(&self) -> u32 {
        1 << (self.monitor & 7).min(3)
    }

    /// Draw the screen from the start of RAM as 0RGB pixels.
    pub fn render(&self, ram: &[u8], width: usize, height: usize, out: &mut Vec<u32>) {
        out.clear();
        if self.monitor & 0x40 != 0 {
            out.resize(width * height, 0);
            return;
        }
        let bpp = self.depth() as usize;
        // Shallow modes use the top end of the lookup table.
        let base = 256 - (1 << bpp);
        for b in &ram[..width * height * bpp / 8] {
            for i in 0..8 / bpp {
                let p = (*b >> (8 - bpp * (i + 1))) as usize & ((1 << bpp) - 1);
                out.push(self.clut[base + p]);
            }
        }
    }
}

impl Default for Rbv {
    fn default() -> Self {
        Self::new()
    }
}
