//! Apple Desktop Bus: the transceiver behind VIA1 plus a keyboard and mouse.

use super::via::Via;
use std::collections::VecDeque;

/// Time to move one byte between the VIA and the transceiver.
const BYTE_TIME: u64 = 280;
/// Interval of the automatic polling while the bus is idle (about 11 ms).
const POLL_TIME: u64 = 8600;

struct Device {
    addr: u8,
    handler: u8,
    srq: bool,
}

pub struct Adb {
    kbd: Device,
    mouse: Device,
    keys: VecDeque<u8>,
    dx: i32,
    dy: i32,
    button: bool,
    button_sent: bool,
    state: u8,
    command: u8,
    data: Vec<u8>,
    index: usize,
    listen: bool,
    /// Moment of the next transfer or poll.
    pub due: u64,
    modifiers: u16,
    /// Last Talk command, repeated by the automatic polling.
    poll: u8,
    trace: bool,
}

impl Adb {
    pub fn new() -> Self {
        Adb {
            kbd: Device { addr: 2, handler: 2, srq: true },
            mouse: Device { addr: 3, handler: 1, srq: true },
            keys: VecDeque::new(),
            dx: 0,
            dy: 0,
            button: false,
            button_sent: false,
            state: 3,
            command: 0,
            data: vec![],
            index: 0,
            listen: false,
            due: u64::MAX,
            modifiers: 0xFFFF,
            poll: 0x3C,
            trace: std::env::var_os("MACM68K_TRACE_ADB").is_some(),
        }
    }

    // ---- user input ------------------------------------------------------

    /// Key transition; `code` is the ADB key code.
    pub fn key(&mut self, code: u8, down: bool) {
        let bit = match code {
            0x36 => 11, // control
            0x39 => 13, // caps lock
            0x38 => 10, // shift
            0x3A => 9,  // option
            0x37 => 8,  // command
            _ => 16,
        };
        if bit < 16 {
            self.modifiers = self.modifiers & !(1 << bit) | (!down as u16) << bit;
        }
        self.keys.push_back(code | if down { 0 } else { 0x80 });
    }

    pub fn mouse_move(&mut self, dx: i32, dy: i32) {
        self.dx += dx;
        self.dy += dy;
    }

    pub fn mouse_button(&mut self, down: bool) {
        self.button = down;
    }

    pub fn idle(&self) -> bool {
        self.keys.is_empty() && self.dx == 0 && self.dy == 0 && self.button == self.button_sent
    }

    fn mouse_pending(&self) -> bool {
        self.dx != 0 || self.dy != 0 || self.button != self.button_sent
    }

    // ---- bus commands ----------------------------------------------------

    fn talk(&mut self, cmd: u8) {
        self.data.clear();
        let (addr, reg) = (cmd >> 4, cmd & 3);
        if addr == self.kbd.addr {
            match reg {
                0 => {
                    if let Some(k) = self.keys.pop_front() {
                        let k2 = if k & 0x7F == 0x7F { Some(k) } else { self.keys.pop_front() };
                        self.data = vec![k, k2.unwrap_or(0xFF)];
                    }
                }
                2 => {
                    let m = (self.modifiers >> 8) as u8 | 0x80;
                    self.data = vec![m & 0x7F | 0x80, 0xFF];
                }
                3 => self.data = vec![0x40 | (self.kbd.srq as u8) << 5 | self.random_addr(), self.kbd.handler],
                _ => {}
            }
        } else if addr == self.mouse.addr {
            match reg {
                0 if self.mouse_pending() => {
                    let dx = self.dx.clamp(-63, 63);
                    let dy = self.dy.clamp(-63, 63);
                    self.dx -= dx;
                    self.dy -= dy;
                    self.button_sent = self.button;
                    self.data = vec![(!self.button as u8) << 7 | dy as u8 & 0x7F, 0x80 | dx as u8 & 0x7F];
                }
                3 => self.data = vec![0x40 | (self.mouse.srq as u8) << 5 | self.random_addr(), self.mouse.handler],
                _ => {}
            }
        }
    }

    fn random_addr(&mut self) -> u8 {
        // Used by the host to separate devices that share an address.
        self.index as u8 + 5 & 15
    }

    fn finish_listen(&mut self) {
        self.listen = false;
        let (addr, reg) = (self.command >> 4, self.command & 3);
        if reg != 3 || self.data.len() < 2 {
            return;
        }
        let (hi, h) = (self.data[0], self.data[1]);
        for d in [&mut self.kbd, &mut self.mouse] {
            if d.addr != addr {
                continue;
            }
            match h {
                0x00 => {
                    d.addr = hi & 15;
                    d.srq = hi & 0x20 != 0;
                }
                0xFE => d.addr = hi & 15,
                0xFD | 0xFF => {}
                1..=3 => d.handler = h,
                _ => {}
            }
            return;
        }
    }

    // ---- transceiver -----------------------------------------------------

    /// The host wrote port B: bits 5-4 select the transfer state.
    pub fn port_b(&mut self, pb: u8, now: u64) {
        let st = pb >> 4 & 3;
        if st == self.state {
            return;
        }
        self.state = st;
        self.due = now + if st == 3 { POLL_TIME } else { BYTE_TIME };
    }

    /// Perform the action that was due. Returns the interrupt line (active
    /// low) in bit 3 of port B.
    pub fn run(&mut self, via: &mut Via, now: u64) {
        self.due = u64::MAX;
        let mut int_n = true;
        match self.state {
            0 => {
                if self.listen {
                    self.finish_listen();
                }
                self.command = via.sr;
                self.index = 0;
                self.data.clear();
                match self.command >> 2 & 3 {
                    2 => self.listen = true,
                    3 => {
                        self.poll = self.command;
                        self.talk(self.command);
                    }
                    _ => {
                        if self.command & 15 == 0 && self.command >> 4 == 0 {
                            self.keys.clear();
                        } else if self.command & 15 == 1 && self.command >> 4 == self.kbd.addr {
                            self.keys.clear();
                        }
                    }
                }
            }
            1 | 2 => {
                if self.listen {
                    self.data.push(via.sr);
                } else {
                    if self.index < self.data.len() {
                        via.sr = self.data[self.index];
                        // Another device asks for attention on the second byte.
                        if self.index == 1 {
                            int_n = !self.srq_pending();
                        }
                    } else {
                        via.sr = 0xFF;
                        int_n = false;
                    }
                    self.index += 1;
                }
            }
            _ => {
                if self.listen {
                    self.finish_listen();
                }
                // Automatic polling; only a reply interrupts the host. A reply
                // the host has not looked at yet comes first.
                if self.index != 0 || self.data.is_empty() {
                    self.talk(self.poll);
                }
                self.index = 0;
                if self.data.is_empty() {
                    if self.srq_pending() {
                        via.sr = self.poll;
                        int_n = false;
                    } else {
                        self.due = now + POLL_TIME;
                        return;
                    }
                } else {
                    via.sr = self.poll;
                }
            }
        }
        if self.trace {
            eprintln!("adb {now}: state {} cmd {:02X} sr {:02X} acr {:02X} int_n {int_n} index {} data {:02X?}", self.state, self.command, via.sr, via.acr, self.index, self.data);
        }
        via.inb = via.inb & !8 | (int_n as u8) << 3;
        via.ifr |= super::via::IRQ_SR;
    }

    /// Does a device other than the polled one have something to say?
    fn srq_pending(&self) -> bool {
        let cur = self.poll >> 4;
        self.kbd.srq && !self.keys.is_empty() && self.kbd.addr != cur
            || self.mouse.srq && self.mouse_pending() && self.mouse.addr != cur
    }
}

impl Default for Adb {
    fn default() -> Self {
        Self::new()
    }
}
