//! Headless runs driven from the command line, used for testing.
//!
//! ```text
//! --at SECONDS:ACTION
//! ```
//!
//! Actions: `type TEXT` (^ = Return), `cmd C` (Command key), `key CODE`,
//! `move X,Y`, `click X,Y`, `double X,Y`, `drag X,Y,X,Y`, `shot FILE`,
//! `floppy FILE`, `depth BITS`, `eject DRIVE`, `off`.

use crate::dev::VIA_HZ;
use crate::disk::{Image, Request};
use crate::keymap;
use crate::mac::Mac;
use crate::png;

enum Do {
    Key(u8, bool),
    Move(i32, i32),
    Button(bool),
    Shot(String),
    Floppy(String),
    Ask(Request),
}

pub struct Script {
    steps: Vec<(u64, Do)>,
}

fn numbers(s: &str) -> Result<Vec<i32>, String> {
    s.split(',').map(|n| n.trim().parse().map_err(|_| format!("bad number in {s:?}"))).collect()
}

impl Script {
    pub fn parse(items: &[String]) -> Result<Script, String> {
        const MS: u64 = VIA_HZ / 1000;
        let mut steps = vec![];
        for it in items {
            let (t, act) = it.split_once(':').ok_or(format!("missing time in {it:?}"))?;
            let mut t = (t.parse::<f64>().map_err(|_| format!("bad time in {it:?}"))? * VIA_HZ as f64) as u64;
            let (verb, arg) = act.split_once(' ').unwrap_or((act, ""));
            let mut put = |d: Do, wait: u64| {
                steps.push((t, d));
                t += wait * MS;
            };
            match verb {
                "type" | "cmd" => {
                    for c in arg.chars() {
                        let c = if c == '^' { '\n' } else { c };
                        let (k, shift) = keymap::from_char(c).ok_or(format!("cannot type {c:?}"))?;
                        let hold = if verb == "cmd" { Some(0x37) } else { shift.then_some(0x38) };
                        if let Some(h) = hold {
                            put(Do::Key(h, true), 60);
                        }
                        put(Do::Key(k, true), 60);
                        put(Do::Key(k, false), 60);
                        if let Some(h) = hold {
                            put(Do::Key(h, false), 60);
                        }
                    }
                }
                "key" => {
                    let k = numbers(arg)?[0] as u8;
                    put(Do::Key(k, true), 60);
                    put(Do::Key(k, false), 60);
                }
                "move" | "click" | "double" | "drag" => {
                    let n = numbers(arg)?;
                    if n.len() < if verb == "drag" { 4 } else { 2 } {
                        return Err(format!("missing position in {it:?}"));
                    }
                    put(Do::Move(n[0], n[1]), 100);
                    if verb != "move" {
                        put(Do::Button(true), 80);
                        if verb == "drag" {
                            for i in 1..=10 {
                                put(Do::Move(n[0] + (n[2] - n[0]) * i / 10, n[1] + (n[3] - n[1]) * i / 10), 50);
                            }
                            put(Do::Move(n[2], n[3]), 300);
                        }
                        put(Do::Button(false), 80);
                    }
                    if verb == "double" {
                        put(Do::Button(true), 80);
                        put(Do::Button(false), 80);
                    }
                }
                "shot" => put(Do::Shot(arg.into()), 0),
                "depth" => put(Do::Ask(Request::Depth(numbers(arg)?[0] as u16)), 0),
                "eject" => put(Do::Ask(Request::Eject(numbers(arg)?[0] as usize & 1)), 0),
                "off" => put(Do::Ask(Request::ShutDown), 0),
                "floppy" => put(Do::Floppy(arg.into()), 0),
                _ => return Err(format!("unknown action {verb:?}")),
            }
        }
        steps.sort_by_key(|s| s.0);
        Ok(Script { steps })
    }

    pub fn run(self, m: &mut Mac, seconds: f64) -> Result<(), String> {
        for (t, d) in self.steps {
            let now = m.cpu.bus.now;
            if t > now {
                m.run(t - now);
            }
            match d {
                Do::Key(k, down) => m.cpu.bus.adb.key(k, down),
                Do::Move(x, y) => m.mouse_to(x, y),
                Do::Button(b) => m.cpu.bus.adb.mouse_button(b),
                Do::Shot(f) => {
                    let mut px = vec![];
                    m.screen(&mut px);
                    let (w, h) = m.size();
                    std::fs::write(&f, png::encode(&px, w, h)).map_err(|e| format!("{f}: {e}"))?;
                }
                Do::Ask(r) => m.cpu.bus.drives.request(r),
                Do::Floppy(f) => m.cpu.insert_floppy(0, Image::open(f.as_ref())?),
            }
            m.cpu.bus.kick_adb();
        }
        let end = (seconds * VIA_HZ as f64) as u64;
        let now = m.cpu.bus.now;
        if end > now {
            m.run(end - now);
        }
        Ok(())
    }
}
