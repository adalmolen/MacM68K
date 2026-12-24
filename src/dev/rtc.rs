//! Real time clock with 256 bytes of battery backed parameter RAM.

pub struct Rtc {
    pub pram: [u8; 256],
    pub seconds: u32,
    pub dirty: bool,
    protect: bool,
    enabled: bool,
    clock: bool,
    shift: u8,
    bits: u8,
    state: State,
    /// Level of the data line while the chip drives it.
    pub out: bool,
}

#[derive(Clone, Copy)]
enum State {
    Command,
    /// Second byte of an extended command: first byte is kept.
    Extended(u8),
    Data(Target),
    Reply,
}

#[derive(Clone, Copy)]
enum Target {
    Second(u8),
    Pram(u8),
    Protect,
    Ignore,
}

impl Rtc {
    pub fn new() -> Self {
        Rtc {
            pram: [0; 256],
            seconds: 0,
            dirty: false,
            protect: false,
            enabled: false,
            clock: false,
            shift: 0,
            bits: 0,
            state: State::Command,
            out: true,
        }
    }

    /// Port B of the VIA: bit 0 data, bit 1 clock, bit 2 enable (active low).
    pub fn lines(&mut self, data: bool, clock: bool, enable_n: bool) {
        if enable_n {
            self.enabled = false;
            self.clock = clock;
            return;
        }
        if !self.enabled {
            self.enabled = true;
            self.bits = 0;
            self.state = State::Command;
            self.clock = clock;
            return;
        }
        let rising = clock && !self.clock;
        let falling = !clock && self.clock;
        self.clock = clock;
        if matches!(self.state, State::Reply) {
            if falling {
                self.out = self.shift & 0x80 != 0;
                self.shift <<= 1;
            }
            return;
        }
        if rising {
            self.shift = self.shift << 1 | data as u8;
            self.bits += 1;
            if self.bits == 8 {
                self.bits = 0;
                self.byte(self.shift);
            }
        }
    }

    fn reply(&mut self, v: u8) {
        self.shift = v;
        self.state = State::Reply;
    }

    fn start(&mut self, read: bool, t: Target) {
        if !read {
            self.state = State::Data(t);
            return;
        }
        let v = match t {
            Target::Second(n) => (self.seconds >> (8 * n)) as u8,
            Target::Pram(a) => self.pram[a as usize],
            _ => 0,
        };
        self.reply(v);
    }

    fn byte(&mut self, v: u8) {
        match self.state {
            State::Command => {
                let read = v & 0x80 != 0;
                let c = v & 0x7F;
                if c & 0x78 == 0x38 {
                    self.state = State::Extended(v);
                    return;
                }
                let t = match c >> 2 {
                    n @ 0..=7 => Target::Second(n & 3),
                    n @ 8..=11 => Target::Pram(n),
                    13 => Target::Protect,
                    n @ 16..=31 => Target::Pram(n),
                    _ => Target::Ignore,
                };
                self.start(read, t);
            }
            State::Extended(first) => {
                let a = (first & 7) << 5 | v >> 2 & 0x1F;
                self.start(first & 0x80 != 0, Target::Pram(a));
            }
            State::Data(t) => {
                self.state = State::Command;
                match t {
                    Target::Protect => self.protect = v & 0x80 != 0,
                    _ if self.protect => {}
                    Target::Second(n) => {
                        let sh = 8 * n as u32;
                        self.seconds = self.seconds & !(0xFF << sh) | (v as u32) << sh;
                    }
                    Target::Pram(a) => {
                        self.dirty |= self.pram[a as usize] != v;
                        self.pram[a as usize] = v;
                    }
                    Target::Ignore => {}
                }
            }
            State::Reply => {}
        }
    }
}

impl Default for Rtc {
    fn default() -> Self {
        Self::new()
    }
}
