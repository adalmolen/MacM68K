//! NuBus video card in slot E: up to 1152x870 pixels in up to 16.7 million
//! colours. The Mac side is in `card/card.s`; this is the frame buffer, the
//! colour table and the host half of the video driver.

use crate::cpu::Cpu;
use crate::mac::Hw;

static ROM: &[u8] = include_bytes!("card/card.bin");

/// The card answers at 0xFExxxxxx.
pub const SLOT: u32 = 0xE;
const BASE: u32 = 0xF000_0000 | SLOT << 24;
pub const VRAM: usize = 4 << 20;
/// Screens that a user can choose.
pub const SIZES: [(usize, usize); 4] = [(640, 480), (832, 624), (1024, 768), (1152, 870)];

/// Length of one block of video parameters in the ROM.
const PARAMS: usize = 46;

const CONTROL_ERR: i16 = -17;
const STATUS_ERR: i16 = -18;

pub struct Card {
    pub vram: Vec<u8>,
    rom: Vec<u8>,
    pub width: usize,
    pub height: usize,
    /// Colour depth as a power of two: 0 = 1 bit, 5 = 32 bits.
    mode: u8,
    default_mode: u8,
    clut: [u32; 256],
    grey: bool,
    interrupts: bool,
}

impl Card {
    pub fn new(width: usize, height: usize) -> Self {
        let mut rom = ROM.to_vec();
        for n in 0..6 {
            let bits = 1u16 << n;
            let direct = bits > 8;
            let (w, h) = (width as u16, height as u16);
            let part = if direct { [5, 8][(bits == 32) as usize] } else { bits };
            #[rustfmt::skip]
            let words = [
                0, PARAMS as u16,
                0, 0, // offset in the frame buffer
                (width * bits as usize / 8) as u16, // bytes per line
                0, 0, h, w, // bounds
                4, // version: 32-bit address
                0, 0, 0, // packing
                72, 0, 72, 0, // pixels per inch
                if direct { 0x10 } else { 0 }, bits, // pixel type and size
                if direct { 3 } else { 1 }, part, // components and their size
                0, 0,
            ];
            let b: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
            rom[n * PARAMS..][..PARAMS].copy_from_slice(&b);
        }
        let at = rom.len() - 12;
        let sum = rom.iter().fold(0u32, |s, b| s.rotate_left(1).wrapping_add(*b as u32));
        rom[at..at + 4].copy_from_slice(&sum.to_be_bytes());
        Card {
            vram: vec![0; VRAM],
            rom,
            width,
            height,
            mode: 0,
            default_mode: 3,
            clut: [0; 256],
            grey: false,
            interrupts: false,
        }
    }

    pub fn depth(&self) -> u32 {
        1 << self.mode
    }

    pub fn interrupts(&self) -> bool {
        self.interrupts
    }

    fn row_bytes(&self) -> usize {
        self.width * self.depth() as usize / 8
    }

    /// Read outside the frame buffer: the declaration ROM ends at the top.
    pub fn read(&self, a: u32) -> u8 {
        let a = a as usize & 0xFF_FFFF;
        match a.checked_sub(0x100_0000 - self.rom.len()) {
            Some(i) => self.rom[i],
            None => self.vram[a % VRAM],
        }
    }

    pub fn write(&mut self, a: u32, v: u8) {
        if let Some(b) = self.vram.get_mut(a as usize & 0xFF_FFFF) {
            *b = v;
        }
    }

    pub fn reset(&mut self) {
        self.interrupts = false;
        self.mode = 0;
        self.clut = std::array::from_fn(|i| if i == 0 { 0xFF_FFFF } else { 0 });
    }

    /// Grey pattern over the whole screen, and grey colours.
    fn clear(&mut self) {
        let colours = 1u32 << self.depth().min(8);
        for (i, c) in self.clut.iter_mut().enumerate() {
            *c = (255 - (i as u32).min(colours - 1) * 255 / (colours - 1)) * 0x01_0101;
        }
        let row = self.row_bytes();
        let (a, b): (&[u8], &[u8]) = match self.mode {
            0 => (&[0xAA], &[0x55]),
            1 => (&[0xCC], &[0x33]),
            2 => (&[0xF0], &[0x0F]),
            3 => (&[0xFF, 0], &[0, 0xFF]),
            4 => (&[0, 0, 0x7F, 0xFF], &[0x7F, 0xFF, 0, 0]),
            _ => (&[0, 0, 0, 0, 0, 255, 255, 255], &[0, 255, 255, 255, 0, 0, 0, 0]),
        };
        for (y, line) in self.vram.chunks_mut(row).take(self.height).enumerate() {
            let p = if y & 1 == 0 { a } else { b };
            line.iter_mut().zip(p.iter().cycle()).for_each(|(d, s)| *d = *s);
        }
    }

    pub fn render(&self, out: &mut Vec<u32>) {
        out.clear();
        let bits = self.depth() as usize;
        for line in self.vram.chunks(self.row_bytes()).take(self.height) {
            match bits {
                32 => out.extend(line.chunks(4).map(|p| u32::from_be_bytes([0, p[1], p[2], p[3]]))),
                16 => out.extend(line.chunks(2).map(|p| {
                    let v = (p[0] as u32) << 8 | p[1] as u32;
                    let part = |s: u32| (v >> s & 31) * 255 / 31;
                    part(10) << 16 | part(5) << 8 | part(0)
                })),
                8 => out.extend(line.iter().map(|p| self.clut[*p as usize])),
                _ => {
                    for b in line {
                        for i in 1..=8 / bits {
                            out.push(self.clut[(*b >> (8 - bits * i)) as usize & ((1 << bits) - 1)]);
                        }
                    }
                }
            }
        }
    }
}

impl Cpu<Hw> {
    /// Service one of the 0x71nn opcodes of the video driver.
    pub fn card_service(&mut self, n: u8) {
        if self.bus.card.is_none() {
            return;
        }
        let pb = self.a[0];
        match n {
            0x10 | 0x12 => self.card().interrupts = n == 0x10,
            0x11 => {}
            0x13 => self.d[0] = self.card_control(pb) as u32,
            0x14 => self.d[0] = self.card_status(pb) as u32,
            _ => return,
        }
        self.bus.card_irq(false);
    }

    fn card(&mut self) -> &mut Card {
        self.bus.card.as_mut().unwrap()
    }

    fn card_control(&mut self, pb: u32) -> i16 {
        let code = self.peek(pb + 26, 2);
        let p = self.peek(pb + 28, 4);
        match code {
            0 | 2 => {
                // Reset or set the mode; the answer is the screen address.
                if code == 2 {
                    let mode = self.peek(p, 2) as u8;
                    if !(0x80..=0x85).contains(&mode) || self.peek(p + 6, 2) != 0 {
                        return CONTROL_ERR;
                    }
                    self.card().mode = mode & 7;
                } else {
                    let c = self.card();
                    c.mode = c.default_mode;
                    self.poke(p, 2, 0x80 | self.bus.card.as_ref().unwrap().mode as u32);
                    self.poke(p + 6, 2, 0);
                }
                self.card().clear();
                self.poke(p + 8, 4, BASE);
                0
            }
            1 => 0,
            3 | 8 => {
                // Colour table entries, for indexed and for direct colour.
                let table = self.peek(p, 4);
                let start = self.peek(p + 4, 2) as u16 as i16;
                let count = self.peek(p + 6, 2);
                for i in 0..=count.min(255) {
                    let e = table + 8 * i;
                    let at = if start < 0 { self.peek(e, 2) } else { start as u32 + i } as usize & 255;
                    let [r, g, b] = [2, 4, 6].map(|o| self.peek(e + o, 2) >> 8);
                    let c = self.card();
                    if c.depth() <= 8 {
                        c.clut[at] = if c.grey {
                            (r * 77 + g * 151 + b * 28 >> 8) * 0x01_0101
                        } else {
                            r << 16 | g << 8 | b
                        };
                    }
                }
                0
            }
            4 => 0, // gamma table: the screen of the host has its own
            5 => {
                self.card().clear();
                0
            }
            6 => {
                self.card().grey = self.peek(p, 1) != 0;
                0
            }
            7 => {
                self.card().interrupts = self.peek(p, 1) == 0;
                0
            }
            9 => {
                self.card().default_mode = self.peek(p, 1) as u8 & 7;
                0
            }
            _ => CONTROL_ERR,
        }
    }

    fn card_status(&mut self, pb: u32) -> i16 {
        let code = self.peek(pb + 26, 2);
        let p = self.peek(pb + 28, 4);
        let (mode, default, grey, on) = {
            let c = self.card();
            (0x80 | c.mode as u32, 0x80 | c.default_mode as u32, c.grey, c.interrupts)
        };
        match code {
            2 => {
                self.poke(p, 2, mode);
                self.poke(p + 6, 2, 0);
                self.poke(p + 8, 4, BASE);
            }
            3 => {
                let table = self.peek(p, 4);
                let start = self.peek(p + 4, 2) as u16 as i16;
                let count = self.peek(p + 6, 2);
                for i in 0..=count.min(255) {
                    let e = table + 8 * i;
                    let at = if start < 0 { self.peek(e, 2) } else { start as u32 + i };
                    let c = self.card().clut[at as usize & 255];
                    self.poke(e, 2, at);
                    for (o, s) in [(2, 16), (4, 8), (6, 0)] {
                        self.poke(e + o, 2, (c >> s & 255) * 0x101);
                    }
                }
            }
            4 => self.poke(p + 6, 2, 1),
            5 => self.poke(p + 8, 4, BASE),
            6 => self.poke(p, 1, grey as u32),
            7 => self.poke(p, 1, !on as u32),
            9 => self.poke(p, 1, default),
            _ => return STATUS_ERR,
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declaration_rom() {
        let c = Card::new(1024, 768);
        let r = &c.rom;
        let n = r.len();
        assert_eq!(r[n - 6..], [0x5A, 0x93, 0x2B, 0xC7, 0, 0x0F]);
        assert_eq!(n % 4, 0);
        let mut s = 0u32;
        for (i, b) in r.iter().enumerate() {
            s = s.rotate_left(1);
            if !(n - 12..n - 8).contains(&i) {
                s = s.wrapping_add(*b as u32);
            }
        }
        assert_eq!(r[n - 12..n - 8], s.to_be_bytes());
        // 8 bits: 1024 bytes per line and the bounds
        assert_eq!(r[3 * PARAMS + 8..][..10], [4, 0, 0, 0, 0, 0, 3, 0, 4, 0]);
        assert_eq!(r[5 * PARAMS + 34..][..8], [0, 0x10, 0, 32, 0, 3, 0, 8]);
    }
}
