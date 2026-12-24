//! Runs the SingleStepTests 68000 suite (MAME-generated .json.bin files)
//! against the core in 68000 mode.
//!
//!     m68ktest [-v] file.json.bin...

use macm68k::cpu::{Bus, BusError, Cpu, Model};

struct Ram {
    mem: Vec<u8>,
    dirty: Vec<u32>,
}

impl Ram {
    fn put(&mut self, a: u32, v: u8) {
        let a = a & 0xFF_FFFF;
        self.dirty.push(a);
        self.mem[a as usize] = v;
    }
}

impl Bus for Ram {
    fn read8(&mut self, a: u32) -> Result<u8, BusError> {
        Ok(self.mem[a as usize & 0xFF_FFFF])
    }
    fn read16(&mut self, a: u32) -> Result<u16, BusError> {
        Ok((self.read8(a)? as u16) << 8 | self.read8(a.wrapping_add(1))? as u16)
    }
    fn read32(&mut self, a: u32) -> Result<u32, BusError> {
        Ok((self.read16(a)? as u32) << 16 | self.read16(a.wrapping_add(2))? as u32)
    }
    fn write8(&mut self, a: u32, v: u8) -> Result<(), BusError> {
        self.put(a, v);
        Ok(())
    }
    fn write16(&mut self, a: u32, v: u16) -> Result<(), BusError> {
        self.put(a, (v >> 8) as u8);
        self.put(a.wrapping_add(1), v as u8);
        Ok(())
    }
    fn write32(&mut self, a: u32, v: u32) -> Result<(), BusError> {
        self.write16(a, (v >> 16) as u16)?;
        self.write16(a.wrapping_add(2), v as u16)
    }
}

struct Reader<'a> {
    b: &'a [u8],
    p: usize,
}

impl Reader<'_> {
    fn u8(&mut self) -> u8 {
        self.p += 1;
        self.b[self.p - 1]
    }
    fn u16(&mut self) -> u16 {
        self.u8() as u16 | (self.u8() as u16) << 8
    }
    fn u32(&mut self) -> u32 {
        self.u16() as u32 | (self.u16() as u32) << 16
    }
}

struct State {
    regs: [u32; 19], // d0-7 a0-6 usp ssp sr pc
    prefetch: [u32; 2],
    ram: Vec<(u32, u16)>,
}

fn state(r: &mut Reader) -> State {
    r.u32();
    assert_eq!(r.u32(), 0x0123_4567);
    let mut regs = [0; 19];
    regs.iter_mut().for_each(|x| *x = r.u32());
    let prefetch = [r.u32(), r.u32()];
    let n = r.u32();
    State { regs, prefetch, ram: (0..n).map(|_| (r.u32(), r.u16())).collect() }
}

/// Condition code bits that the manual leaves undefined.
fn undefined(op: u16, name: &str) -> u16 {
    if name.starts_with("CHK") {
        return 0x0F;
    }
    if name.starts_with("DIV") {
        return if op & 0xF0C0 == 0x80C0 { 0x0C } else { 0 };
    }
    0
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let verbose = args.first().is_some_and(|a| a == "-v");
    if verbose {
        args.remove(0);
    }
    let mut cpu = Cpu::new(Ram { mem: vec![0; 1 << 24], dirty: vec![] }, Model::M68000);
    let (mut total, mut failed, mut skipped) = (0, 0, 0);
    for f in &args {
        let data = std::fs::read(f).expect("cannot read test file");
        let mut r = Reader { b: &data, p: 0 };
        assert_eq!(r.u32(), 0x1A3F_5D71);
        let n = r.u32();
        let (mut bad, mut skip) = (0, 0);
        let mut shown = 0;
        for _ in 0..n {
            r.u32();
            assert_eq!(r.u32(), 0xABC1_2367);
            r.u32();
            r.u32();
            let len = r.u32() as usize;
            let name = String::from_utf8_lossy(&data[r.p..r.p + len]).into_owned();
            r.p += len;
            let a = state(&mut r);
            let b = state(&mut r);
            r.u32();
            r.u32();
            r.u32();
            let mut addr_err = false;
            for _ in 0..r.u32() {
                let k = r.u8();
                r.u32();
                if k != 0 {
                    r.p += 20;
                    addr_err |= k >= 4;
                }
            }
            // Not comparable: address error frames of the 68000 do not exist on a
            // 68030, the trace bit is masked below, and LINK A7 pushes the
            // decremented pointer as the programmer's manual describes it.
            let traced = name.contains("MOVEfromSR") && a.regs[17] & 0x8000 != 0;
            if addr_err || traced || name.contains("LINK A7") && !name.contains("UNLINK") {
                skip += 1;
                continue;
            }
            for a in std::mem::take(&mut cpu.bus.dirty) {
                cpu.bus.mem[a as usize] = 0;
            }
            for &(ad, v) in &a.ram {
                cpu.bus.write16(ad, v).unwrap();
            }
            let start = a.regs[18].wrapping_sub(4);
            cpu.bus.write16(start, a.prefetch[0] as u16).unwrap();
            cpu.bus.write16(start.wrapping_add(2), a.prefetch[1] as u16).unwrap();
            cpu.set_sr(0x2700);
            cpu.stopped = false;
            cpu.halted = false;
            cpu.d.copy_from_slice(&a.regs[0..8]);
            cpu.a[..7].copy_from_slice(&a.regs[8..15]);
            cpu.a[7] = a.regs[16];
            cpu.usp = a.regs[15];
            cpu.set_sr(a.regs[17] as u16);
            // Tracing would add an exception that the tests leave out.
            cpu.trace = 0;
            cpu.pc = start;
            cpu.step();
            let sr = cpu.sr();
            let (usp, ssp) = if cpu.s { (cpu.usp, cpu.a[7]) } else { (cpu.a[7], cpu.isp) };
            let mut diff = String::new();
            let m = !undefined(a.prefetch[0] as u16, f.rsplit('/').next().unwrap()) & 0x7FFF;
            let mut got = [0u32; 19];
            got[..8].copy_from_slice(&cpu.d);
            got[8..15].copy_from_slice(&cpu.a[..7]);
            got[15] = usp;
            got[16] = ssp;
            got[17] = (sr & m) as u32;
            // While stopped the suite counts the program counter from the operand.
            got[18] = cpu.pc.wrapping_add(if cpu.stopped { 0 } else { 4 });
            for i in 0..19 {
                let want = if i == 17 { b.regs[17] & m as u32 } else { b.regs[i] };
                if got[i] != want {
                    diff += &format!(" r{i}: got {:08X} want {want:08X}", got[i]);
                }
            }
            for &(ad, v) in &b.ram {
                let g = cpu.bus.read16(ad).unwrap();
                if g != v {
                    // The stacked SR and undefined flags are not compared.
                    if (g ^ v) & m == 0 && ad == ssp & 0xFF_FFFF {
                        continue;
                    }
                    diff += &format!(" [{ad:06X}]: got {g:04X} want {v:04X}");
                }
            }
            if !diff.is_empty() {
                bad += 1;
                if verbose && shown < 4 {
                    shown += 1;
                    println!("  {name} sr {:04X}:{diff}", a.regs[17]);
                }
            }
        }
        if bad > 0 {
            println!("{f}: {bad} of {} failed", n - skip);
        }
        total += n - skip;
        failed += bad;
        skipped += skip;
    }
    println!("{} of {total} passed, {skipped} cases skipped", total - failed);
    std::process::exit((failed > 0) as i32);
}
