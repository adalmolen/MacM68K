//! NCR 5380 SCSI controller with an empty bus. Disks are served by the
//! emulator's own disk driver, so the ROM only has to find nobody home.

#[derive(Default)]
pub struct Scsi {
    data: u8,
    icr: u8,
    mode: u8,
    tcr: u8,
}

impl Scsi {
    pub fn read(&mut self, reg: u32) -> u8 {
        match reg & 7 {
            0 => if self.icr & 1 != 0 { self.data } else { 0 },
            // Arbitration on an idle bus is won at once.
            1 => self.icr | (self.mode & 1) << 6,
            2 => self.mode,
            3 => self.tcr,
            4 => {
                let i = self.icr;
                (i & 0x80) | (i & 0x08) << 3 | (i & 0x04) >> 1
            }
            5 => ((self.icr & 0x10) >> 4) | (self.icr & 0x02),
            _ => 0,
        }
    }

    pub fn write(&mut self, reg: u32, v: u8) {
        match reg & 7 {
            0 => self.data = v,
            1 => {
                self.icr = v & 0x9F;
                if v & 0x80 != 0 {
                    *self = Scsi { icr: 0x80, ..Default::default() };
                }
            }
            2 => self.mode = v,
            3 => self.tcr = v & 0x0F,
            _ => {}
        }
    }
}
