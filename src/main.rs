use macm68k::{disk::Image, mac::Mac, script::Script};

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let (mut rom, mut disks, mut at) = (None, vec![], vec![]);
    let (mut seconds, mut memory) = (60.0, 32);
    let (mut dump, mut wav) = (None, None);
    let mut pram = vec![];
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--rom" => rom = Some(value()?),
            "--disk" => disks.push(value()?),
            "--at" => at.push(value()?),
            "--seconds" => seconds = value()?.parse().map_err(|_| "bad number of seconds")?,
            "--memory" => memory = value()?.parse().map_err(|_| "bad amount of memory")?,
            "--pram" => {
                let v = value()?;
                let (a, b) = v.split_once('=').ok_or("--pram needs ADDRESS=VALUE")?;
                let hex = |s| u8::from_str_radix(s, 16).map_err(|_| format!("bad --pram {v}"));
                pram.push((hex(a)?, hex(b)?));
            }
            "--wav" => wav = Some(value()?),
            "--dump" => dump = Some(value()?),
            _ => return Err(format!("unknown option {a}")),
        }
    }
    let rom = rom.ok_or("--rom FILE is missing")?;
    let rom = std::fs::read(&rom).map_err(|e| format!("Cannot read {rom}: {e}"))?;
    let mut m = Mac::new(rom, memory)?;
    for (a, b) in pram {
        m.cpu.bus.rtc.pram[a as usize] = b;
    }
    for d in &disks {
        let img = Image::open(d.as_ref())?;
        if img.blocks <= 2880 {
            m.cpu.insert_floppy(0, img);
        } else {
            m.cpu.bus.drives.add_fixed(img);
        }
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
    println!("pc {:08X} sr {:04X} a7 {:08X} halted {} time {:.1}s", c.pc, c.sr(), c.a[7], c.halted, c.bus.now as f64 / 783_360.0);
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
        std::process::exit(1);
    }
}
