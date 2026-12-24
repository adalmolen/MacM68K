#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! MacM68K: a colour Macintosh with a Motorola 68030.

use macm68k::{config::Config, disk::Image, mac::Mac, script::Script};

const USAGE: &str = "\
MacM68K, a colour Macintosh with a Motorola 68030

usage: macm68k [IMAGE...] [options]

IMAGE...            disk images for the two floppy drives
--rom FILE          ROM of a Macintosh IIci
--disk IMAGE        hard disk image; may be given more than once
--memory MB         installed memory: 8, 20, 32, 80 or 128
--screen WxH        video card with 640x480, 832x624, 1024x768 or 1152x870
                    pixels in up to 16.7 million colours, or \"built-in\"

Without a window, for testing:
--headless          run and stop by itself
--seconds N         emulated seconds to run (default 60)
--at SECONDS:ACTION type TEXT, cmd C, key CODE, move X,Y, click X,Y,
                    double X,Y, drag X,Y,X,Y, shot FILE, floppy FILE,
                    depth BITS, eject DRIVE, off
--wav FILE          record the sound
--dump FILE         save the memory at the end
--clock SECONDS     time at the start, counted from 1904
--pram ADDR=VALUE   change a byte of the parameter RAM

The settings are in the folder MacM68K in your home folder.";

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let (mut rom, mut disks, mut at) = (None, vec![], vec![]);
    let (mut seconds, mut memory) = (60.0, None);
    let (mut dump, mut wav) = (None, None);
    let mut pram = vec![];
    let mut clock = 0;
    let mut screen: Option<Config> = None;
    let mut headless = !cfg!(feature = "gui");
    let mut floppies = vec![];
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or(format!("{a} needs a value"));
        // Paths are relative to the current folder.
        let full = |p: String| std::path::absolute(&p).map_or(p, |f| f.to_string_lossy().into());
        match a.as_str() {
            "--rom" => rom = Some(full(value()?)),
            "--disk" => disks.push(full(value()?)),
            "--at" => at.push(value()?),
            "--seconds" => seconds = value()?.parse().map_err(|_| "bad number of seconds")?,
            "--memory" => memory = Some(value()?.parse().map_err(|_| "bad amount of memory")?),
            "--screen" => {
                let mut c = Config { screen: value()?, ..Default::default() };
                if c.screen == "built-in" {
                    c.screen.clear();
                } else if c.card().is_none() {
                    return Err(format!("There is no screen of {}.", c.screen));
                }
                screen = Some(c);
            }
            "--pram" => {
                let v = value()?;
                let (a, b) = v.split_once('=').ok_or("--pram needs ADDRESS=VALUE")?;
                let hex = |s| u8::from_str_radix(s, 16).map_err(|_| format!("bad --pram {v}"));
                pram.push((hex(a)?, hex(b)?));
            }
            "--clock" => clock = value()?.parse().map_err(|_| "bad time")?,
            "--wav" => wav = Some(value()?),
            "--dump" => dump = Some(value()?),
            "--headless" => headless = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            _ if a.starts_with('-') => return Err(format!("unknown option {a}\n\n{USAGE}")),
            _ => floppies.push(full(a)),
        }
    }
    #[cfg(feature = "gui")]
    if !headless {
        let change = |c: &mut Config| {
            c.screen = screen.map_or(std::mem::take(&mut c.screen), |s| s.screen);
            c.rom = rom.unwrap_or(std::mem::take(&mut c.rom));
            c.memory_mb = memory.unwrap_or(c.memory_mb);
            if !disks.is_empty() {
                c.disks = disks;
            }
        };
        return macm68k::app::run(floppies.into_iter().map(Into::into).collect(), change);
    }
    let _ = headless;
    let rom = rom.ok_or("--rom FILE is missing")?;
    let rom = std::fs::read(&rom).map_err(|e| format!("Cannot read {rom}: {e}"))?;
    let mut m = Mac::new(rom, memory.unwrap_or(32), screen.and_then(|s| s.card()))?;
    m.cpu.bus.rtc.seconds = clock;
    for (a, b) in pram {
        m.cpu.bus.rtc.pram[a as usize] = b;
    }
    for d in &disks {
        m.cpu.bus.drives.add_fixed(Image::open(d.as_ref())?);
    }
    for (i, f) in floppies.iter().take(2).enumerate() {
        m.cpu.insert_floppy(i, Image::open(f.as_ref())?);
    }
    Script::parse(&at)?.run(&mut m, seconds)?;
    if std::env::var_os("MACM68K_TRACE_PRAM").is_some() {
        for (i, l) in m.cpu.bus.rtc.pram.chunks(16).enumerate() {
            println!("pram {:02X}: {l:02X?}", i * 16);
        }
    }
    if let Some(f) = wav {
        let data = &m.cpu.bus.audio;
        let rate = macm68k::dev::asc::RATE;
        let mut w = vec![];
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&(36 + data.len() as u32 * 4).to_le_bytes());
        w.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
        w.extend_from_slice(&rate.to_le_bytes());
        w.extend_from_slice(&(rate * 4).to_le_bytes());
        w.extend_from_slice(b"\x04\0\x10\0data");
        w.extend_from_slice(&(data.len() as u32 * 4).to_le_bytes());
        data.iter().flatten().for_each(|s| w.extend_from_slice(&s.to_le_bytes()));
        std::fs::write(&f, w).map_err(|e| format!("{f}: {e}"))?;
    }
    let c = &m.cpu;
    println!("pc {:08X} sr {:04X} a7 {:08X} halted {} result {:?} off {} time {:.1}s", c.pc, c.sr(), c.a[7], c.halted, c.bus.drives.result, c.bus.rbv.power_off, c.bus.now as f64 / 783_360.0);
    if let Some(f) = dump {
        // Memory as the running program sees it.
        let mut out = vec![0; m.cpu.bus.ram.len()];
        for (i, page) in out.chunks_mut(256).enumerate() {
            if let Some(p) = m.cpu.peek_addr(i as u32 * 256).filter(|p| *p < 0x800_0000) {
                let p = m.cpu.bus.ram_index(p);
                page.copy_from_slice(&m.cpu.bus.ram[p..p + 256]);
            }
        }
        std::fs::write(f, out).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("macm68k: {e}");
        #[cfg(feature = "gui")]
        if !std::env::args().any(|a| a == "--headless") {
            rfd::MessageDialog::new().set_title("MacM68K").set_description(&e).set_level(rfd::MessageLevel::Error).show();
        }
        std::process::exit(1);
    }
}
