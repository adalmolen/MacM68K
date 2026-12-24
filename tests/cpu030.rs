//! 68020/68030 additions, the 68882 and the MMU, checked with short
//! hand-assembled programs.

use macm68k::cpu::{Bus, BusError, Cpu, Model};

struct Ram(Vec<u8>);

impl Bus for Ram {
    fn read8(&mut self, a: u32) -> Result<u8, BusError> {
        self.0.get(a as usize).copied().ok_or(BusError)
    }
    fn read16(&mut self, a: u32) -> Result<u16, BusError> {
        Ok((self.read8(a)? as u16) << 8 | self.read8(a + 1)? as u16)
    }
    fn read32(&mut self, a: u32) -> Result<u32, BusError> {
        Ok((self.read16(a)? as u32) << 16 | self.read16(a + 2)? as u32)
    }
    fn write8(&mut self, a: u32, v: u8) -> Result<(), BusError> {
        *self.0.get_mut(a as usize).ok_or(BusError)? = v;
        Ok(())
    }
    fn write16(&mut self, a: u32, v: u16) -> Result<(), BusError> {
        self.write8(a, (v >> 8) as u8)?;
        self.write8(a + 1, v as u8)
    }
    fn write32(&mut self, a: u32, v: u32) -> Result<(), BusError> {
        self.write16(a, (v >> 16) as u16)?;
        self.write16(a + 2, v as u16)
    }
}

fn machine(code: &[u16]) -> Cpu<Ram> {
    let mut c = Cpu::new(Ram(vec![0; 0x20000]), Model::M68030);
    c.bus.write32(0, 0x8000).unwrap();
    c.bus.write32(4, 0x1000).unwrap();
    for v in 2..64 {
        c.bus.write32(v * 4, 0x4000 + v * 16).unwrap();
    }
    for (i, w) in code.iter().enumerate() {
        c.bus.write16(0x1000 + 2 * i as u32, *w).unwrap();
    }
    c.reset();
    c
}

fn double(c: &mut Cpu<Ram>, a: u32) -> f64 {
    f64::from_bits((c.bus.read32(a).unwrap() as u64) << 32 | c.bus.read32(a + 4).unwrap() as u64)
}

#[test]
fn scaled_and_memory_indirect() {
    // MOVE.L (4,A0,D0.W*4),D1 ; MOVE.L ([8,A0],D0.W*2,2),D2
    let mut c = machine(&[0x2230, 0x0404, 0x2430, 0x0326, 0x0008, 0x0002]);
    c.a[0] = 0x2000;
    c.d[0] = 3;
    c.bus.write32(0x2010, 0x1234_5678).unwrap();
    c.bus.write32(0x2008, 0x3000).unwrap();
    c.bus.write32(0x3008, 0xCAFE_BABE).unwrap();
    c.step();
    c.step();
    assert_eq!((c.d[1], c.d[2]), (0x1234_5678, 0xCAFE_BABE));
    assert_eq!(c.pc, 0x100C);
}

#[test]
fn long_multiply_divide() {
    // MULU.L D1,D3:D2 ; DIVU.L D1,D3:D2 ; DIVS.L D5,D4 (remainder in D6)
    let mut c = machine(&[0x4C01, 0x2403, 0x4C41, 0x2403, 0x4C45, 0x4806]);
    (c.d[1], c.d[2]) = (0x1234_5678, 0x9ABC_DEF0);
    c.step();
    assert_eq!((c.d[3], c.d[2]), (0x0B00_EA4E, 0x242D_2080));
    c.d[2] += 7;
    c.step();
    assert_eq!((c.d[2], c.d[3]), (0x9ABC_DEF0, 7));
    (c.d[4], c.d[5]) = (-17i32 as u32, 5);
    c.step();
    assert_eq!((c.d[4] as i32, c.d[6] as i32), (-3, -2));
}

#[test]
fn bit_fields() {
    // BFEXTU D0{4:8},D1 ; BFINS D1,(A0){-3:10} ; BFFFO D2{0:32},D3 ; BFEXTS (A0){-3:10},D4
    let mut c = machine(&[0xE9C0, 0x1108, 0xEFD0, 0x194A, 0xEDC2, 0x3000, 0xEBD0, 0x494A]);
    c.d[0] = 0x0AB0_0000;
    c.d[2] = 0x0000_4000;
    c.d[5] = -3i32 as u32;
    c.a[0] = 0x2000;
    c.step();
    assert_eq!(c.d[1], 0xAB);
    c.d[1] = 0x2AB;
    c.step();
    // 10 bits 1010101011 starting at bit 5 of the byte before A0
    assert_eq!(c.bus.read32(0x1FFF).unwrap(), 0x0556_0000);
    c.step();
    assert_eq!(c.d[3], 17);
    c.step();
    assert_eq!(c.d[4], 0xFFFF_FEAB);
}

#[test]
fn compare_and_swap() {
    // CAS.W D0,D1,(A0) twice; CMP2.B (A1),D2 ; EXTB.L D3
    let mut c = machine(&[0x0CD0, 0x0040, 0x0CD0, 0x0040, 0x00D1, 0x2000, 0x49C3]);
    c.a[0] = 0x2000;
    c.a[1] = 0x2100;
    c.bus.write16(0x2000, 5).unwrap();
    c.bus.write16(0x2100, 0xF010).unwrap();
    (c.d[0], c.d[1], c.d[2], c.d[3]) = (5, 9, 0xFF, 0x80);
    c.step();
    assert!(c.z && c.bus.read16(0x2000).unwrap() == 9);
    c.step();
    assert!(!c.z && c.d[0] == 9);
    c.step();
    assert!(!c.c);
    c.step();
    assert_eq!(c.d[3], 0xFFFF_FF80);
}

#[test]
fn exception_frames() {
    // DIVU.W D0,D1 (divide by zero) -> format 2 frame, RTE returns behind it
    let mut c = machine(&[0x82C0, 0x4E71]);
    c.bus.write16(0x4050, 0x4E73).unwrap();
    c.step();
    assert_eq!(c.pc, 0x4050);
    assert_eq!(c.bus.read32(c.a[7] + 2).unwrap(), 0x1002);
    assert_eq!(c.bus.read16(c.a[7] + 6).unwrap(), 0x2014);
    assert_eq!(c.bus.read32(c.a[7] + 8).unwrap(), 0x1000);
    c.step();
    assert_eq!((c.pc, c.a[7]), (0x1002, 0x8000));
}

#[test]
fn bus_error_restart_and_software_completion() {
    // MOVE.L (A0)+,D0 from an empty address
    let mut c = machine(&[0x2018, 0x4E71]);
    c.a[0] = 0x0010_0000;
    c.bus.write16(0x4020, 0x4E73).unwrap();
    c.step();
    assert_eq!((c.pc, c.a[0]), (0x4020, 0x0010_0000));
    let sp = c.a[7];
    assert_eq!(c.bus.read16(sp + 6).unwrap(), 0xB008);
    assert_eq!(c.bus.read32(sp + 0x10).unwrap(), 0x0010_0000);
    let ssw = c.bus.read16(sp + 10).unwrap();
    assert_eq!(ssw, 0x0145);
    // The handler supplies the data itself.
    c.bus.write16(sp + 10, ssw & !0x100).unwrap();
    c.bus.write32(sp + 0x2C, 0xFEED_F00D).unwrap();
    c.step();
    c.step();
    assert_eq!((c.d[0], c.a[0], c.pc, c.a[7]), (0xFEED_F00D, 0x0010_0004, 0x1002, 0x8000));
}

#[test]
fn mmu_translates_and_write_protects() {
    // PMOVE (A0),CRP ; PMOVE (A1),TC ; MOVE.L (A2),D0 ; MOVE.L D0,(A3) ; PTESTW #5,(A3),#7
    let mut c = machine(&[0xF010, 0x4C00, 0xF011, 0x4000, 0x2012, 0x2680]);
    // One table: 8 initial bits skipped, 12-bit index, 4K pages.
    for i in 0..32 {
        c.bus.write32(0x10000 + 4 * i, i << 12 | 1).unwrap();
    }
    c.bus.write32(0x10000 + 4 * 0x20, 0x6000 | 1).unwrap(); // page 20000 -> 6000
    c.bus.write32(0x10000 + 4 * 0x21, 0x7000 | 5).unwrap(); // read-only
    c.bus.write32(0x2000, 0x7FFF_0002).unwrap();
    c.bus.write32(0x2004, 0x10000).unwrap();
    c.bus.write32(0x2008, 0x80C8_C000).unwrap();
    c.bus.write32(0x6010, 0x0BAD_CAFE).unwrap();
    (c.a[0], c.a[1], c.a[2], c.a[3]) = (0x2000, 0x2008, 0x20010, 0x21000);
    c.step();
    c.step();
    assert_eq!(c.pc, 0x1008);
    c.step();
    assert_eq!(c.d[0], 0x0BAD_CAFE);
    c.step();
    assert_eq!(c.pc, 0x4020, "write to a protected page must fault");
    assert_eq!(c.bus.read32(c.a[7] + 0x10).unwrap(), 0x21000);
}

/// Every monadic function against the host's own math library.
#[test]
fn fpu_functions() {
    let funcs: [(u16, fn(f64) -> f64, &[f64]); 19] = [
        (0x02, f64::sinh, &[0.3, -2.0, 1e-5]),
        (0x04, f64::sqrt, &[2.0, 9.0, 1e-300]),
        (0x06, f64::ln_1p, &[1e-9, 0.7, -0.5]),
        (0x08, f64::exp_m1, &[1e-9, 0.7, -3.5]),
        (0x09, f64::tanh, &[0.2, -1.5, 300.0]),
        (0x0A, f64::atan, &[0.1, 0.9, -40.0]),
        (0x0C, f64::asin, &[0.1, 0.9, -0.999]),
        (0x0D, f64::atanh, &[0.01, 0.9, -0.5]),
        (0x0E, f64::sin, &[0.5, 100.0, -3.0]),
        (0x0F, f64::tan, &[0.5, 100.0, -3.0]),
        (0x10, f64::exp, &[1.0, 50.25, -700.0]),
        (0x11, f64::exp2, &[0.5, 10.0, -9.75]),
        (0x12, |x| 10f64.powf(x), &[0.5, 22.0, -9.75]),
        (0x14, f64::ln, &[10.0, 0.999, 1e200]),
        (0x15, f64::log10, &[1000.0, 0.5, 7.0]),
        (0x16, f64::log2, &[8.0, 0.3, 7.0]),
        (0x19, f64::cosh, &[0.3, -2.0, 20.0]),
        (0x1C, f64::acos, &[0.1, -0.9, 0.0]),
        (0x1D, f64::cos, &[0.5, 100.0, -3.0]),
    ];
    for (code, f, xs) in funcs {
        for &x in xs {
            // Fxxx.D (A0),FP1 ; FMOVE.D FP1,(A1)
            let mut c = machine(&[0xF210, 0x5480 | code, 0xF211, 0x7480]);
            (c.a[0], c.a[1]) = (0x2000, 0x2010);
            c.bus.write32(0x2000, (x.to_bits() >> 32) as u32).unwrap();
            c.bus.write32(0x2004, x.to_bits() as u32).unwrap();
            c.step();
            c.step();
            let (got, want) = (double(&mut c, 0x2010), f(x));
            assert!((got - want).abs() <= want.abs() * 1e-15, "op {code:02X} of {x}: {got} instead of {want}");
        }
    }
}

#[test]
fn fpu_arithmetic_and_formats() {
    // FMOVE.L D0,FP0 ; FDIV.W D1,FP0 ; FMOVE.P FP0,(A0){#5} ; FMOVE.P (A0),FP1
    // FMOVE.D FP1,(A1) ; FCMP.X FP1,FP0 ; FBOGT +6 ; FREM.W D2,FP0 ; FMOVE.L FP0,D3
    let mut c = machine(&[
        0xF200, 0x4000, 0xF201, 0x5020, 0xF210, 0x6C05, 0xF210, 0x4C80, 0xF211, 0x7480, 0xF200, 0x0438, 0xF292, 0x0004,
        0x4E71, 0x4E71, 0xF202, 0x5025, 0xF203, 0x6000,
    ]);
    (c.d[0], c.d[1], c.d[2]) = (-100_000i32 as u32, 7, 1000);
    (c.a[0], c.a[1]) = (0x2000, 0x2010);
    for _ in 0..7 {
        c.step();
    }
    assert_eq!(c.bus.read32(0x2000).unwrap(), 0x8004_0001);
    assert_eq!(c.bus.read32(0x2004).unwrap(), 0x4286_0000);
    assert_eq!(double(&mut c, 0x2010), -14286.0);
    // -14285.71 > -14286, so the branch lands on the FREM.
    assert_eq!(c.pc, 0x101E);
    c.step();
    c.step();
    c.step();
    // IEEE remainder of -14285.714 by 1000 is -285.714 with quotient -14.
    assert_eq!(c.d[3] as i32, -286);
    assert_eq!(c.fpu.sr >> 16 & 0xFF, 0x8E);
}

#[test]
fn fpu_movem_and_state_frames() {
    // FMOVE.B D0,FP2 ; FMOVEM.X FP2/FP3,-(A7) ; FSAVE -(A7) ; FMOVE.B D1,FP2
    // FRESTORE (A7)+ ; FMOVEM.X (A7)+,FP2/FP3
    let mut c = machine(&[0xF200, 0x5900, 0xF227, 0xE00C, 0xF327, 0xF201, 0x5900, 0xF35F, 0xF21F, 0xD030]);
    (c.d[0], c.d[1]) = (3, 4);
    for _ in 0..3 {
        c.step();
    }
    assert_eq!(c.a[7], 0x8000 - 24 - 0x3C);
    assert_eq!(c.bus.read32(0x8000 - 24).unwrap(), 0x4000_0000);
    for _ in 0..3 {
        c.step();
    }
    assert_eq!(c.a[7], 0x8000);
    assert_eq!(c.fpu.fp[2].man, 0xC000_0000_0000_0000);
}

#[test]
fn time_of_day_after_1993() {
    // DIVU.W #43200,D0 ; DIVU.W #43201,D1
    let mut c = machine(&[0x80FC, 43200, 0x82FC, 43201]);
    let clock = 89_864u32 * 43200 + 12_345;
    (c.d[0], c.d[1]) = (clock, clock);
    c.step();
    c.step();
    assert_eq!(c.d[0], 12_345 << 16 | (89_864 & 0xFFFF));
    assert_eq!(c.d[1], clock);
}
