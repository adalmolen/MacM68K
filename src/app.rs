//! The window: the picture of the Mac with a bar of controls below it, a
//! menu, and the screen that asks for a ROM and a disk at the first start.

use crate::card::SIZES;
use crate::config::{Config, MEMORY};
use crate::dev::VIA_HZ;
use crate::disk::{Image, Request};
use crate::hosttime;
use crate::mac::{self, Mac};
use crate::runner::Runner;
use crate::scale::{Scaler, fit};
use minifb::{InputCallback, Key, MouseButton, MouseMode, ScaleMode, Window, WindowOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

static FONT: &[u8; 4096] = include_bytes!("../assets/font8x16.bin");

/// Height of the bar below the picture.
const BAR: usize = 24;

const BLACK: u32 = 0;
const WHITE: u32 = 0xFF_FFFF;
const FACE: u32 = 0xDD_DDDD;
const EDGE: u32 = 0x99_9999;
const DIM: u32 = 0x77_7777;
const SELECT: u32 = 0x33_3399;
const DESK: u32 = 0x66_6699;
const BUSY: u32 = 0x33_CC33;

// ---------------------------------------------------------------- drawing

#[derive(Clone, Copy)]
struct Rect {
    x: usize,
    y: usize,
    w: usize,
    h: usize,
}

impl Rect {
    fn has(&self, p: (i32, i32)) -> bool {
        let inside = |v: i32, a: usize, n: usize| v >= a as i32 && v < (a + n) as i32;
        inside(p.0, self.x, self.w) && inside(p.1, self.y, self.h)
    }
}

/// The picture before it is scaled to the window.
struct Canvas {
    w: usize,
    h: usize,
    px: Vec<u32>,
}

impl Canvas {
    fn fill(&mut self, r: Rect, c: u32) {
        for y in r.y..(r.y + r.h).min(self.h) {
            self.px[y * self.w + r.x.min(self.w)..][..r.w.min(self.w.saturating_sub(r.x))].fill(c);
        }
    }

    fn frame(&mut self, r: Rect, c: u32) {
        let Rect { x, y, w, h } = r;
        self.fill(Rect { h: 1, ..r }, c);
        self.fill(Rect { w: 1, ..r }, c);
        self.fill(Rect { x, y: y + h - 1, w, h: 1 }, c);
        self.fill(Rect { x: x + w - 1, y, w: 1, h }, c);
    }

    fn text(&mut self, x: usize, y: usize, s: &str, c: u32) {
        for (i, ch) in s.chars().enumerate() {
            let code = match ch {
                ' '..='~' => ch as usize,
                '►' => 0x10,
                '·' => 0xFA,
                _ => b'?' as usize,
            };
            for (row, bits) in FONT[code * 16..][..16].iter().enumerate() {
                for col in (0..8).filter(|col| bits & 0x80 >> col != 0) {
                    let (px, py) = (x + i * 8 + col, y + row);
                    if px < self.w && py < self.h {
                        self.px[py * self.w + px] = c;
                    }
                }
            }
        }
    }

    /// A box with a shadow, as Mac windows have.
    fn panel(&mut self, r: Rect) {
        self.fill(Rect { x: r.x + 2, y: r.y + 2, ..r }, BLACK);
        self.fill(r, WHITE);
        self.frame(r, BLACK);
    }
}

/// At most `n` characters of a name, with the middle left out.
fn short(s: &str, n: usize) -> String {
    let c: Vec<char> = s.chars().collect();
    if c.len() <= n {
        return s.into();
    }
    let tail = (n - 2) / 2;
    c[..n - 2 - tail].iter().chain(&['.', '.']).chain(&c[c.len() - tail..]).collect()
}

fn file_name(p: impl AsRef<Path>) -> String {
    let p = p.as_ref();
    p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into())
}

// --------------------------------------------------------------- keyboard

/// ADB code of a key. On a PC keyboard Alt is the Command key, because it
/// sits next to the space bar, and the Windows key is Option.
fn adb_code(k: Key) -> Option<u8> {
    use Key::*;
    let mac = cfg!(target_os = "macos");
    Some(match k {
        A => 0x00, S => 0x01, D => 0x02, F => 0x03, H => 0x04, G => 0x05, Z => 0x06, X => 0x07,
        C => 0x08, V => 0x09, B => 0x0B, Q => 0x0C, W => 0x0D, E => 0x0E, R => 0x0F, Y => 0x10,
        T => 0x11, Key1 => 0x12, Key2 => 0x13, Key3 => 0x14, Key4 => 0x15, Key6 => 0x16,
        Key5 => 0x17, Equal => 0x18, Key9 => 0x19, Key7 => 0x1A, Minus => 0x1B, Key8 => 0x1C,
        Key0 => 0x1D, RightBracket => 0x1E, O => 0x1F, U => 0x20, LeftBracket => 0x21, I => 0x22,
        P => 0x23, Enter => 0x24, L => 0x25, J => 0x26, Apostrophe => 0x27, K => 0x28,
        Semicolon => 0x29, Backslash => 0x2A, Comma => 0x2B, Slash => 0x2C, N => 0x2D, M => 0x2E,
        Period => 0x2F, Tab => 0x30, Space => 0x31, Backquote => 0x32, Backspace => 0x33,
        Escape => 0x35, LeftCtrl | RightCtrl => 0x36,
        LeftSuper | RightSuper => if mac { 0x37 } else { 0x3A },
        LeftAlt | RightAlt => if mac { 0x3A } else { 0x37 },
        LeftShift | RightShift => 0x38, CapsLock => 0x39,
        Left => 0x3B, Right => 0x3C, Down => 0x3D, Up => 0x3E,
        NumPadDot => 0x41, NumPadAsterisk => 0x43, NumPadPlus => 0x45, NumLock => 0x47,
        NumPadSlash => 0x4B, NumPadEnter => 0x4C, NumPadMinus => 0x4E,
        NumPad0 => 0x52, NumPad1 => 0x53, NumPad2 => 0x54, NumPad3 => 0x55, NumPad4 => 0x56,
        NumPad5 => 0x57, NumPad6 => 0x58, NumPad7 => 0x59, NumPad8 => 0x5B, NumPad9 => 0x5C,
        F5 => 0x60, F6 => 0x61, F7 => 0x62, F3 => 0x63, F8 => 0x64, F9 => 0x65, F11 => 0x67,
        F10 => 0x6D, Insert => 0x72, Home => 0x73, PageUp => 0x74, Delete => 0x75, F4 => 0x76,
        End => 0x77, F2 => 0x78, PageDown => 0x79, F1 => 0x7A,
        _ => return None,
    })
}

/// Key changes in the order in which they happen, also those shorter than
/// one frame.
struct Keys(Arc<Mutex<Vec<(Key, bool)>>>);

impl InputCallback for Keys {
    fn add_char(&mut self, _: u32) {}

    fn set_key_state(&mut self, key: Key, down: bool) {
        self.0.lock().unwrap().push((key, down));
    }
}

// ------------------------------------------------------------------- menu

#[derive(Clone, Copy, PartialEq)]
enum Item {
    Floppy(usize),
    Disk(usize),
    Colours,
    Screen,
    Memory,
    Volume,
    Rom,
    Restart,
    Power,
    Quit,
}

const MENU: [Item; 12] = [
    Item::Floppy(0),
    Item::Floppy(1),
    Item::Disk(0),
    Item::Disk(1),
    Item::Colours,
    Item::Screen,
    Item::Memory,
    Item::Volume,
    Item::Rom,
    Item::Restart,
    Item::Power,
    Item::Quit,
];
const ROW: usize = 22;
const MENU_W: usize = 520;

/// Numbers of colours; the last two need the video card.
const DEPTHS: [(u32, &str); 6] = [(1, "2"), (2, "4"), (4, "16"), (8, "256"), (16, "32768"), (32, "16.7M")];

/// What the bar shows; a change means that it must be drawn again.
#[derive(Clone, PartialEq, Default)]
struct Status {
    floppy: [Option<String>; 2],
    on: bool,
    depth: u32,
    card: bool,
    busy: bool,
}

struct App {
    cfg: Config,
    dir: PathBuf,
    runner: Runner,
    status: Status,
    /// Selected row while the menu is open.
    menu: Option<usize>,
    message: Option<(String, Instant)>,
    /// A request the Mac has not answered yet.
    waiting: Option<(Request, Instant)>,
    quit: bool,
    caps: bool,
}

impl App {
    fn say(&mut self, s: impl Into<String>) {
        let s = s.into();
        eprintln!("macm68k: {s}");
        self.message = Some((s, Instant::now()));
    }

    fn ready(&self) -> bool {
        !self.cfg.rom.is_empty()
    }

    fn save(&self) {
        self.cfg.save(&self.dir.join("macm68k.toml"));
    }

    // ---- the machine -----------------------------------------------------

    fn build(&mut self) -> Result<Mac, String> {
        let rom = std::fs::read(&self.cfg.rom).map_err(|e| format!("Cannot read {}: {e}", self.cfg.rom))?;
        let mut m = Mac::new(rom, self.cfg.memory_mb, self.cfg.card())?;
        if let Ok(p) = std::fs::read(self.dir.join("pram.bin"))
            && let Ok(p) = p.try_into()
        {
            m.cpu.bus.rtc.pram = p;
        }
        m.cpu.bus.rtc.seconds = hosttime::mac_now();
        for d in self.cfg.disks.clone() {
            match Image::open(d.as_ref()) {
                Ok(i) => m.cpu.bus.drives.add_fixed(i),
                Err(e) => self.say(e),
            }
        }
        Ok(m)
    }

    fn power_on(&mut self) {
        // The old machine closes its disk files first.
        *self.runner.machine() = None;
        match self.build() {
            Ok(m) => *self.runner.machine() = Some(m),
            Err(e) => self.say(e),
        }
    }

    fn save_pram(&self, m: &mut Mac) {
        if std::mem::take(&mut m.cpu.bus.rtc.dirty) {
            let _ = std::fs::write(self.dir.join("pram.bin"), m.cpu.bus.rtc.pram);
        }
    }

    fn power_off(&mut self) {
        if let Some(mut m) = self.runner.machine().take() {
            self.save_pram(&mut m);
        }
    }

    /// Let the Mac close its files and disks, then switch it off.
    fn shut_down(&mut self) {
        let m = self.runner.machine().take();
        if let Some(mut m) = m {
            m.cpu.bus.drives.request(Request::ShutDown);
            let limit = Instant::now() + Duration::from_secs(3);
            for _ in 0..200 {
                if m.cpu.bus.rbv.power_off || m.cpu.halted || Instant::now() > limit {
                    break;
                }
                m.run(VIA_HZ / 20);
                m.cpu.bus.audio.clear();
            }
            self.save_pram(&mut m);
        }
    }

    fn ask(&mut self, r: Request) {
        if let Some(m) = self.runner.machine().as_mut() {
            m.cpu.bus.drives.request(r);
        }
        self.waiting = Some((r, Instant::now()));
    }

    /// Look at the outcome of a request.
    fn follow_up(&mut self, result: Option<i16>) {
        let Some((r, since)) = self.waiting else { return };
        match result {
            Some(0) => {}
            Some(-47) => self.say("The disk is in use. Quit the program that uses it first."),
            Some(e) => self.say(format!("The Mac refused this (error {e}).")),
            None if since.elapsed() > Duration::from_secs(4) && self.status.on => {
                self.say("The Mac is busy; it will follow as soon as it can.");
            }
            None => return,
        }
        if let (Request::Depth(bits), Some(0)) = (r, result) {
            let name = DEPTHS.iter().find(|d| d.0 == bits as u32).map_or("", |d| d.1);
            self.say(format!("{name} colours"));
        }
        self.waiting = None;
    }

    // ---- files -----------------------------------------------------------

    fn pick(&mut self, title: &str, rom: bool) -> Option<PathBuf> {
        let start = if self.cfg.disk_dir.is_empty() { self.dir.clone() } else { self.cfg.disk_dir.clone().into() };
        let mut d = rfd::FileDialog::new().set_title(title).set_directory(start);
        if !rom {
            d = d
                .add_filter("Disk images", &["dsk", "img", "image", "hda", "hfs", "hfv", "dc42", "DSK", "IMG"])
                .add_filter("All files", &["*"]);
        }
        let p = d.pick_file()?;
        self.cfg.disk_dir = p.parent().map_or(String::new(), |p| p.to_string_lossy().into());
        Some(p)
    }

    fn set_rom(&mut self, p: &Path) -> bool {
        let name = file_name(p);
        match std::fs::read(p).map_err(|e| format!("Cannot read {name}: {e}")).and_then(|r| mac::check_rom(&r)) {
            Ok(()) => {
                self.cfg.rom = p.to_string_lossy().into();
                self.save();
                true
            }
            Err(e) => {
                self.say(e);
                false
            }
        }
    }

    /// Look for a ROM file in the MacM68K folder.
    fn find_rom(&mut self) {
        for f in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let size = f.metadata().map_or(0, |m| m.len());
            if size == mac::ROM_SIZE as u64 && std::fs::read(f.path()).is_ok_and(|r| mac::check_rom(&r).is_ok()) {
                self.cfg.rom = f.path().to_string_lossy().into();
                return;
            }
        }
    }

    fn insert(&mut self, i: usize, p: &Path) {
        let name = file_name(p);
        if self.cfg.disks.iter().any(|d| Path::new(d) == p) {
            self.say(format!("{name} is already in use as a hard disk."));
            return;
        }
        match Image::open(p) {
            Ok(img) => {
                if let Some(m) = self.runner.machine().as_mut() {
                    m.cpu.insert_floppy(i, img);
                }
                self.say(format!("Drive {}: {name}", i + 1));
            }
            Err(e) => self.say(e),
        }
    }

    // ---- actions ---------------------------------------------------------

    fn label(&self, i: Item) -> String {
        let hard = |n: usize| self.cfg.disks.get(n).map_or("none".into(), |d| short(&file_name(d), 30));
        match i {
            Item::Floppy(n) => match &self.status.floppy[n] {
                Some(f) => format!("Drive {}: eject {}", n + 1, short(f, 34)),
                None => format!("Drive {}: insert a disk image...", n + 1),
            },
            Item::Disk(0) => format!("Start-up disk: {}", hard(0)),
            Item::Disk(n) => format!("Second hard disk: {}", hard(n)),
            Item::Colours => match DEPTHS.iter().find(|d| d.0 == self.status.depth) {
                Some(d) => format!("Colours: {}", d.1),
                None => "Colours".into(),
            },
            Item::Screen => match self.cfg.card() {
                Some((w, h)) => format!("Screen: {w}x{h}, up to 16.7M colours (video card)"),
                None => "Screen: 640x480, up to 256 colours (built-in)".into(),
            },
            Item::Memory => format!("Memory: {} MB", self.cfg.memory_mb),
            Item::Volume => format!("Sound volume: {}%", (self.cfg.volume * 100.0).round()),
            Item::Rom => format!("ROM: {}", short(&file_name(&self.cfg.rom), 40)),
            Item::Restart => "Restart the Mac".into(),
            Item::Power => if self.status.on { "Switch the Mac off" } else { "Switch the Mac on" }.into(),
            Item::Quit => "Quit MacM68K".into(),
        }
    }

    /// Carry out a menu item; `step` is -1 or 1 to change a value.
    fn act(&mut self, i: Item, step: i32) {
        match i {
            Item::Floppy(_) | Item::Colours if !self.status.on => self.say("The Mac is switched off."),
            Item::Floppy(n) if self.status.floppy[n].is_some() => self.ask(Request::Eject(n)),
            Item::Floppy(n) => {
                if let Some(p) = self.pick(&format!("Disk image for drive {}", n + 1), false) {
                    self.insert(n, &p);
                }
            }
            Item::Disk(n) => {
                if n > self.cfg.disks.len() {
                    self.say("Choose a start-up disk first.");
                } else if n == 1 && self.cfg.disks.len() > 1 {
                    self.cfg.disks.truncate(1);
                    self.say("Second hard disk removed after a restart.");
                } else if let Some(p) = self.pick("Hard disk image", false) {
                    match Image::open(&p) {
                        Ok(_) => {
                            let p = p.to_string_lossy().to_string();
                            if n < self.cfg.disks.len() {
                                self.cfg.disks[n] = p;
                            } else {
                                self.cfg.disks.push(p);
                            }
                            if self.status.on {
                                self.say("The disk is used after a restart.");
                            }
                        }
                        Err(e) => self.say(e),
                    }
                }
                self.save();
            }
            Item::Colours => {
                let at = DEPTHS.iter().position(|d| d.0 == self.status.depth).unwrap_or(3) as i32;
                let n = if self.status.card { 6 } else { 4 };
                let d = DEPTHS[(at + step).rem_euclid(n) as usize];
                self.ask(Request::Depth(d.0 as u16));
            }
            Item::Screen => {
                // The built-in video comes before the sizes of the card.
                let at = self.cfg.card().map_or(0, |s| 1 + SIZES.iter().position(|i| *i == s).unwrap_or(0));
                let n = (at as i32 + step).rem_euclid(SIZES.len() as i32 + 1) as usize;
                self.cfg.screen = if n == 0 { String::new() } else { format!("{}x{}", SIZES[n - 1].0, SIZES[n - 1].1) };
                self.say("The screen changes after a restart.");
                self.save();
            }
            Item::Memory => {
                let at = MEMORY.iter().position(|m| *m == self.cfg.memory_mb).unwrap_or(2) as i32;
                self.cfg.memory_mb = MEMORY[(at + step).rem_euclid(MEMORY.len() as i32) as usize];
                self.say(format!("{} MB after a restart", self.cfg.memory_mb));
                self.save();
            }
            Item::Volume => {
                let v = (self.cfg.volume * 10.0).round() as i32 + step;
                self.cfg.volume = v.rem_euclid(11) as f32 / 10.0;
                self.runner.set_volume(self.cfg.volume);
            }
            Item::Rom => {
                if let Some(p) = self.pick("ROM of a Macintosh IIci", true)
                    && self.set_rom(&p)
                {
                    self.say("The ROM is used after a restart.");
                }
            }
            Item::Restart => {
                self.shut_down();
                self.power_on();
            }
            Item::Power => {
                if self.status.on {
                    self.shut_down();
                } else {
                    self.power_on();
                }
            }
            Item::Quit => self.quit = true,
        }
    }

    fn menu_box(&self, w: usize, h: usize) -> Rect {
        let mh = MENU.len() * ROW + 50;
        Rect { x: (w - MENU_W) / 2, y: (h - mh) / 2, w: MENU_W, h: mh }
    }

    fn menu_row(&self, w: usize, h: usize, p: (i32, i32)) -> Option<usize> {
        let b = self.menu_box(w, h);
        (0..MENU.len()).find(|i| Rect { y: b.y + 26 + i * ROW, h: ROW, ..b }.has(p))
    }

    /// A key while the menu is open.
    fn menu_key(&mut self, k: Key) {
        let Some(at) = self.menu else { return };
        let n = MENU.len();
        let value = matches!(MENU[at], Item::Colours | Item::Screen | Item::Memory | Item::Volume);
        match k {
            Key::Up => self.menu = Some((at + n - 1) % n),
            Key::Down => self.menu = Some((at + 1) % n),
            Key::Left if value => self.act(MENU[at], -1),
            Key::Right if value => self.act(MENU[at], 1),
            Key::Enter | Key::NumPadEnter | Key::Space => self.choose(at),
            Key::Escape => self.menu = None,
            _ => {}
        }
    }

    fn choose(&mut self, row: usize) {
        let i = MENU[row];
        // The menu stays open to change a value once more.
        self.menu = matches!(i, Item::Colours | Item::Screen | Item::Memory | Item::Volume).then_some(row);
        self.act(i, 1);
    }

    // ---- pictures --------------------------------------------------------

    /// Positions of the controls in the bar.
    fn bar(w: usize, h: usize) -> [(Rect, Item); 4] {
        let y = h - BAR;
        let side = 210;
        [
            (Rect { x: 0, y, w: side, h: BAR }, Item::Floppy(0)),
            (Rect { x: side, y, w: side, h: BAR }, Item::Floppy(1)),
            (Rect { x: 2 * side, y, w: 120, h: BAR }, Item::Colours),
            (Rect { x: 2 * side + 120, y, w: w - 2 * side - 120, h: BAR }, Item::Quit),
        ]
    }

    fn draw_bar(&self, c: &mut Canvas) {
        for (r, item) in Self::bar(c.w, c.h) {
            c.fill(r, FACE);
            c.fill(Rect { h: 1, ..r }, WHITE);
            c.fill(Rect { x: r.x + r.w - 1, w: 1, ..r }, EDGE);
            let (tx, ty) = (r.x + 10, r.y + 4);
            match item {
                Item::Floppy(n) => {
                    let (s, col) = match &self.status.floppy[n] {
                        Some(f) => (short(f, 20), BLACK),
                        None => ("empty".into(), DIM),
                    };
                    c.text(tx, ty, &format!("{}: {s}", n + 1), col);
                }
                Item::Colours => {
                    let s = if self.status.on { self.label(item) } else { "Colours".into() };
                    c.text(tx, ty, &s, if self.status.on { BLACK } else { DIM });
                }
                _ => {
                    c.text(tx, ty, "F12 menu", BLACK);
                    let light = Rect { x: r.x + r.w - 14, y: r.y + 8, w: 8, h: 8 };
                    c.fill(light, if self.status.busy { BUSY } else { EDGE });
                    c.frame(light, DIM);
                }
            }
        }
    }

    fn draw_menu(&self, c: &mut Canvas, at: usize) {
        let b = self.menu_box(c.w, c.h);
        c.panel(b);
        c.text(b.x + 12, b.y + 5, "MacM68K", BLACK);
        c.text(b.x + b.w - 12 - 19 * 8, b.y + 5, "Macintosh IIci 25MHz", DIM);
        for (i, item) in MENU.iter().enumerate() {
            let r = Rect { x: b.x + 1, y: b.y + 26 + i * ROW, w: b.w - 2, h: ROW };
            if i == at {
                c.fill(r, SELECT);
            }
            c.text(r.x + 14, r.y + 3, &self.label(*item), if i == at { WHITE } else { BLACK });
        }
        c.text(b.x + 12, b.y + b.h - 20, "Arrows and Return, or the mouse. Esc closes the menu.", DIM);
    }

    /// Rows of the first-start screen.
    fn setup_buttons(w: usize) -> [Rect; 3] {
        [190, 270, 370].map(|y| Rect { x: (w - 400) / 2, y, w: 400, h: 30 })
    }

    fn draw_setup(&self, c: &mut Canvas) {
        c.fill(Rect { x: 0, y: 0, w: c.w, h: c.h }, DESK);
        let b = Rect { x: (c.w - 540) / 2, y: 40, w: 540, h: 390 };
        c.panel(b);
        let x = b.x + 24;
        for (y, s) in [
            (60, "Welcome to MacM68K"),
            (90, "MacM68K is a colour Macintosh with a Motorola 68030 processor."),
            (108, "It needs two files that you have to bring yourself:"),
            (150, "1. The ROM of a Macintosh IIci (512 KB)"),
            (242, "2. A hard disk image with Mac OS, such as System 7"),
            (310, "The Mac writes to this disk image, so keep a copy of the"),
            (328, "original in a safe place."),
        ] {
            c.text(x, y, s, BLACK);
        }
        let rom = if self.ready() { short(&file_name(&self.cfg.rom), 44) } else { "Choose the ROM file...".into() };
        let disk = self.cfg.disks.first().map_or("Choose the disk image...".into(), |d| short(&file_name(d), 44));
        for (i, (r, s)) in Self::setup_buttons(c.w).into_iter().zip([rom, disk, "Start the Mac".into()]).enumerate() {
            let on = i < 2 || self.ready();
            c.fill(r, FACE);
            c.frame(r, if on { BLACK } else { EDGE });
            c.text(r.x + (r.w - s.chars().count() * 8) / 2, r.y + 7, &s, if on { BLACK } else { DIM });
        }
    }

    fn draw_message(&self, c: &mut Canvas, s: &str) {
        // Long messages take more lines.
        let wide = c.w / 8 - 6;
        let mut lines = vec![String::new()];
        for word in s.split(' ') {
            let last = lines.last_mut().unwrap();
            if !last.is_empty() && last.chars().count() + word.chars().count() >= wide {
                lines.push(word.into());
            } else {
                if !last.is_empty() {
                    last.push(' ');
                }
                last.push_str(word);
            }
        }
        let n = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0).min(wide);
        let (w, h) = (n * 8 + 24, lines.len() * 18 + 12);
        let b = Rect { x: (c.w - w) / 2, y: c.h - BAR - h - 12, w, h };
        c.panel(b);
        for (i, l) in lines.iter().enumerate() {
            c.text(b.x + 12, b.y + 7 + i * 18, l, BLACK);
        }
    }
}

// -------------------------------------------------------------- main loop

/// Start with the settings from the MacM68K folder; `floppies` go into the
/// drives and `configure` can change settings for this run.
pub fn run(floppies: Vec<PathBuf>, configure: impl FnOnce(&mut Config)) -> Result<(), String> {
    let dir = crate::config::data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Cannot make {}: {e}", dir.display()))?;
    let mut cfg = Config::load(&dir.join("macm68k.toml"));
    configure(&mut cfg);

    let (w, h) = (cfg.window.0.clamp(320, 8000), cfg.window.1.clamp(252, 8000));
    let options = WindowOptions { resize: true, scale_mode: ScaleMode::AspectRatioStretch, ..Default::default() };
    let mut win = Window::new("MacM68K", w as usize, h as usize, options).map_err(|e| format!("Cannot open a window: {e}"))?;
    win.set_target_fps(60);
    let keys = Arc::new(Mutex::new(vec![]));
    win.set_input_callback(Box::new(Keys(keys.clone())));

    #[cfg(feature = "audio")]
    let audio = crate::audio::Audio::open();
    #[cfg(feature = "audio")]
    let runner = match &audio {
        Some(a) => Runner::start(a.sink()),
        None => Runner::start(|_| {}),
    };
    #[cfg(not(feature = "audio"))]
    let runner = Runner::start(|_| {});
    runner.set_volume(cfg.volume);

    let mut app = App {
        cfg,
        dir,
        runner,
        status: Status::default(),
        menu: None,
        message: None,
        waiting: None,
        quit: false,
        caps: false,
    };
    if !app.ready() {
        app.find_rom();
    }
    let mut setup = !app.ready() || app.cfg.disks.is_empty();
    if !setup {
        app.power_on();
        for (i, f) in floppies.iter().take(2).enumerate() {
            app.insert(i, f);
        }
    }

    let mut c = Canvas { w: 640, h: 480 + BAR, px: vec![] };
    let mut screen = vec![];
    let mut held: Vec<Key> = vec![];
    let mut button = false;
    let mut last_pos = None;
    let mut hidden = false;
    let mut scaler = Scaler::default();
    let mut shown: (Vec<u32>, (usize, usize)) = (vec![], (0, 0));
    let mut out = vec![];
    let (mut activity, mut busy_until) = (0, Instant::now());
    let mut pram_saved = Instant::now();

    while win.is_open() && !app.quit && app.runner.alive() {
        // ---- keyboard ----
        let mut changes = std::mem::take(&mut *keys.lock().unwrap());
        // A key release can get lost, for example when another window opens.
        let active = win.is_active();
        for k in &held {
            if !active || !win.is_key_down(*k) {
                changes.push((*k, false));
            }
        }
        for (k, down) in changes {
            if down == held.contains(&k) {
                continue;
            }
            if down {
                held.push(k);
            } else {
                held.retain(|h| *h != k);
            }
            if k == Key::F12 {
                if down && !setup {
                    app.menu = if app.menu.is_some() { None } else { Some(0) };
                }
                continue;
            }
            if app.menu.is_some() && down {
                app.menu_key(k);
                continue;
            }
            let down = if k == Key::CapsLock && !cfg!(target_os = "macos") {
                // The Caps Lock key of a Mac stays down while it is on.
                if !down {
                    continue;
                }
                app.caps = !app.caps;
                app.caps
            } else {
                down
            };
            if let (Some(code), Some(m)) = (adb_code(k), app.runner.machine().as_mut()) {
                m.cpu.bus.adb.key(code, down);
                m.cpu.bus.kick_adb();
            }
        }

        // ---- mouse ----
        let (ww, wh) = win.get_size();
        let (fx, fy, fw, fh) = fit(c.w, c.h, ww.max(1), wh.max(1));
        let pos = win.get_unscaled_mouse_pos(MouseMode::Pass).map(|(x, y)| {
            let at = |v: f32, o: usize, n: usize, full: usize| ((v - o as f32) * n as f32 / full as f32).floor() as i32;
            (at(x, fx, c.w, fw), at(y, fy, c.h, fh))
        });
        let down = win.get_mouse_down(MouseButton::Left) || win.take_mouse_presses() & 1 != 0;
        let pressed = down && !button;
        let picture = Rect { x: 0, y: 0, w: c.w, h: c.h - BAR };
        let over = pos.is_some_and(|p| picture.has(p)) && app.menu.is_none() && !setup && app.status.on && active;
        if hidden != over {
            win.set_cursor_visibility(!over);
            hidden = over;
        }
        if let Some(m) = app.runner.machine().as_mut() {
            if let Some((x, y)) = pos
                && app.menu.is_none()
                && active
            {
                m.mouse_to(x, y);
            }
            if (over && pressed) || (button && !down) {
                m.cpu.bus.adb.mouse_button(down);
                m.cpu.bus.kick_adb();
            }
        }
        if let Some(at) = app.menu
            && let Some(p) = pos
        {
            let row = app.menu_row(c.w, c.h, p);
            if pressed {
                match row {
                    Some(r) => app.choose(r),
                    None => app.menu = None,
                }
            } else if row.is_some() && row != Some(at) && pos != last_pos {
                app.menu = row;
            }
        } else if pressed && let Some(p) = pos {
            if setup {
                match App::setup_buttons(c.w).iter().position(|r| r.has(p)) {
                    Some(0) => {
                        if let Some(p) = app.pick("ROM of a Macintosh IIci", true) {
                            app.set_rom(&p);
                        }
                    }
                    Some(1) => {
                        app.cfg.disks.truncate(1);
                        app.act(Item::Disk(0), 1);
                    }
                    Some(2) if app.ready() => {
                        setup = false;
                        app.save();
                        app.power_on();
                    }
                    _ => {}
                }
            } else if let Some((_, i)) = App::bar(c.w, c.h).into_iter().find(|b| b.0.has(p)) {
                match i {
                    Item::Quit => app.menu = Some(0),
                    i => app.act(i, 1),
                }
            } else if !app.status.on {
                app.power_on();
            }
        }
        button = down;
        last_pos = pos;

        // ---- state of the machine ----
        let mut status = Status::default();
        let mut result = None;
        let mut off = false;
        if let Some(m) = app.runner.machine().as_mut() {
            m.screen(&mut screen);
            (c.w, c.h) = (m.size().0, m.size().1 + BAR);
            off = m.cpu.bus.rbv.power_off;
            result = m.cpu.bus.drives.result;
            status.on = true;
            status.depth = m.depth();
            status.card = m.cpu.bus.card.is_some();
            for i in 0..2 {
                status.floppy[i] = m.cpu.bus.drives.floppy(i).map(|i| file_name(&i.path));
            }
            if activity != m.cpu.bus.drives.activity {
                activity = m.cpu.bus.drives.activity;
                busy_until = Instant::now() + Duration::from_millis(80);
            }
            status.busy = Instant::now() < busy_until;
            if pram_saved.elapsed() > Duration::from_secs(2) {
                pram_saved = Instant::now();
                app.save_pram(m);
            }
        }
        app.status = status;
        if off {
            app.power_off();
            app.status = Status::default();
        }
        app.follow_up(result);

        // ---- picture ----
        c.px.clear();
        if app.status.on {
            c.px.extend_from_slice(&screen);
        }
        c.px.resize(c.w * c.h, BLACK);
        if setup {
            app.draw_setup(&mut c);
        } else if !app.status.on {
            let s = "The Mac is switched off. Click here to switch it on.";
            c.text((c.w - s.len() * 8) / 2, c.h / 2 - 20, s, FACE);
        }
        app.draw_bar(&mut c);
        if let Some(at) = app.menu {
            app.draw_menu(&mut c, at);
        }
        match &app.message {
            Some((_, t)) if t.elapsed() > Duration::from_secs(5) => app.message = None,
            Some((s, _)) => app.draw_message(&mut c, s),
            None => {}
        }
        // macOS counts in points; two pixels per point keep Retina sharp.
        let dense = if cfg!(target_os = "macos") { 2 } else { 1 };
        let size = (ww * dense, wh * dense);
        if size.0 == 0 || size.1 == 0 || (shown.0 == c.px && shown.1 == size) {
            win.update();
            continue;
        }
        scaler.draw(&c.px, c.w, &mut out, size.0, size.1);
        std::mem::swap(&mut shown.0, &mut c.px);
        shown.1 = size;
        win.update_with_buffer(&out, size.0, size.1).map_err(|e| e.to_string())?;
    }

    if !app.runner.alive() {
        return Err("The machine stopped because of an internal error.".into());
    }
    let (ww, wh) = win.get_size();
    if ww > 0 && wh > 0 {
        app.cfg.window = (ww as u32, wh as u32);
    }
    app.save();
    drop(win);
    app.shut_down();
    Ok(())
}
