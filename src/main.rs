use macm68k::{mac::*, png};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rom = std::fs::read(&args[0]).expect("cannot read the ROM");
    let secs: f64 = args.get(1).map_or(5.0, |s| s.parse().unwrap());
    let mut m = Mac::new(rom, 32).unwrap_or_else(|e| panic!("{e}"));
    for f in &args[2.min(args.len())..] {
        let img = macm68k::disk::Image::open(f.as_ref()).unwrap();
        if img.blocks <= 2880 {
            m.cpu.insert_floppy(0, img);
        } else {
            m.cpu.bus.drives.add_fixed(img);
        }
    }
    let step = (secs * 783_360.0 / 40.0) as u64;
    let hist = std::env::var_os("HIST").is_some();
    let mut ring = vec![];
    let stop = std::env::var("STOP").map_or(1, |s| u32::from_str_radix(&s, 16).unwrap());
    for i in 0..40 {
        if std::env::var_os("RING").is_some() {
            let end = m.cpu.bus.now + step;
            while m.cpu.bus.now < end && !m.cpu.halted && m.cpu.pc != stop {
                if ring.len() == 60 {
                    ring.remove(0);
                }
                ring.push((m.cpu.pc, m.cpu.a, m.cpu.d));
                m.step();
            }
            if m.cpu.halted || m.cpu.pc == stop {
                for (pc, a, d) in &ring {
                    println!("{pc:08X} a {} d {}", a.map(|v| format!("{v:X}")).join(" "), d.map(|v| format!("{v:X}")).join(" "));
                }
                return;
            }
        } else {
            m.run(step);
        }
        let c = &m.cpu;
        if hist {
            println!(
                "{:5.2}s pc {:08X} sr {:04X} a7 {:08X} d0 {:08X} a0 {:08X} irq {} halted {} vbr {:X} tc {:X} mon {:02X}",
                (i + 1) as f64 * secs / 40.0, c.pc, c.sr(), c.a[7], c.d[0], c.a[0], c.irq, c.halted, c.vbr, c.mmu.tc, c.bus.rbv.monitor
            );
        }
    }
    if let Ok(f) = std::env::var("DUMP") {
        let mut out = vec![0; m.cpu.bus.ram.len()];
        for (i, page) in out.chunks_mut(256).enumerate() {
            if let Some(p) = m.cpu.peek_addr(i as u32 * 256).filter(|p| *p < 0x800_0000) {
                let p = m.cpu.bus.ram_index(p);
                page.copy_from_slice(&m.cpu.bus.ram[p..p + 256]);
            }
        }
        std::fs::write(f, out).unwrap();
    }
    let mut px = vec![];
    m.screen(&mut px);
    std::fs::write("/tmp/shot.png", png::encode(&px, WIDTH, HEIGHT)).unwrap();
}
