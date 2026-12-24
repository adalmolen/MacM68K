//! Disk images and the host half of the replacement disk driver.

use crate::cpu::Cpu;
use crate::mac::Hw;
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// Where the ".Sony" driver lives in the IIci ROM, and its size.
const DRIVER_AT: usize = 0x6_C3E0;
const DRIVER_LEN: usize = 0x1944;
static DRIVER: &[u8] = include_bytes!("driver/sony.bin");

// Mac OS result codes
const CONTROL_ERR: i16 = -17;
const STATUS_ERR: i16 = -18;
const IO_ERR: i16 = -36;
const PARAM_ERR: i16 = -50;
const W_PR_ERR: i16 = -44;
const NS_DRV_ERR: i16 = -56;
const OFF_LIN_ERR: i16 = -65;

/// An opened disk image: a bare volume, a partitioned disk or DiskCopy 4.2.
pub struct Image {
    pub path: PathBuf,
    file: File,
    offset: u64,
    pub blocks: u32,
    pub read_only: bool,
    /// Has a System Folder to start from.
    bootable: bool,
}

impl Image {
    pub fn open(path: &Path) -> Result<Image, String> {
        let shown = path.display();
        let (mut file, read_only) = match OpenOptions::new().read(true).write(true).open(path) {
            Ok(f) => (f, false),
            Err(_) => (File::open(path).map_err(|e| format!("Cannot open {shown}: {e}"))?, true),
        };
        let len = file.metadata().map_err(|e| format!("Cannot read {shown}: {e}"))?.len();
        let mut head = vec![0; 64 * 512];
        let n = file.read(&mut head).map_err(|e| format!("Cannot read {shown}: {e}"))?;
        head.truncate(n);
        let long = |o: usize| head.get(o..o + 4).map_or(0, |b| u32::from_be_bytes(b.try_into().unwrap()));
        let word = |o: usize| (long(o) >> 16) as u16;
        let volume = |o: usize| matches!(word(o + 0x400), 0x4244 | 0xD2D7);
        let (mut offset, mut size) = (0, len);
        if !volume(0) {
            if volume(84) && word(82) == 0x0100 {
                (offset, size) = (84, long(64) as u64);
            } else if let Some(p) = (1..63).map(|i| i * 512).find(|&p| word(p) == 0x504D && head.get(p + 48..p + 57) == Some(b"Apple_HFS")) {
                (offset, size) = (long(p + 8) as u64 * 512, long(p + 12) as u64 * 512);
            }
        }
        if size < 1024 || offset + size > len {
            return Err(format!("{shown} is not a usable disk image."));
        }
        let mut img = Image { path: path.into(), file, offset, blocks: (size / 512) as u32, read_only, bootable: false };
        // Boot blocks, and the folder that Mac OS starts from.
        let mut b = [0; 1536];
        img.bootable = img.read(0, &mut b).is_ok() && b[..2] == *b"LK" && b[0x400 + 92..][..4] != [0; 4];
        Ok(img)
    }

    fn read(&mut self, pos: u64, buf: &mut [u8]) -> std::io::Result<()> {
        self.file.seek(SeekFrom::Start(self.offset + pos))?;
        self.file.read_exact(buf)
    }

    fn write(&mut self, pos: u64, buf: &[u8]) -> std::io::Result<()> {
        self.file.seek(SeekFrom::Start(self.offset + pos))?;
        self.file.write_all(buf)
    }
}

pub struct Drive {
    pub image: Option<Image>,
    pub floppy: bool,
    /// Address of the drive status record in Mac memory.
    record: u32,
    /// The system still has to be told about a new disk.
    announce: bool,
}

#[derive(Default)]
pub struct Drives {
    pub list: Vec<Drive>,
    requests: VecDeque<Request>,
    /// Disks that go into the drives as soon as Mac OS runs: the ROM ejects
    /// every disk that it cannot start from.
    later: [Option<Image>; 2],
    /// Mac OS runs and polls the driver.
    up: bool,
    /// Outcome of the last request: 0 or a Mac OS error code.
    pub result: Option<i16>,
    /// Counts transfers, for the disk light.
    pub activity: u32,
}

/// Work for the driver to do inside the Mac, at a moment that is safe.
#[derive(Clone, Copy, PartialEq)]
pub enum Request {
    /// Bits per pixel of the main screen.
    Depth(u16),
    /// Unmount and eject the disk in floppy drive 0 or 1.
    Eject(usize),
    ShutDown,
}

/// Put the replacement driver into the ROM without changing its checksum.
pub fn patch_rom(rom: &mut [u8]) {
    let sum = |b: &[u8]| b.chunks(2).map(|w| u16::from_be_bytes([w[0], w[1]]) as u32).sum::<u32>();
    let area = &mut rom[DRIVER_AT..DRIVER_AT + DRIVER_LEN];
    let old = sum(area);
    area.fill(0);
    area[..DRIVER.len()].copy_from_slice(DRIVER);
    let mut rest = old - sum(area);
    for w in area[DRIVER.len().next_multiple_of(2)..].chunks_mut(2) {
        let v = rest.min(0xFFFF);
        w.copy_from_slice(&(v as u16).to_be_bytes());
        rest -= v;
    }
    assert_eq!(rest, 0, "no room to balance the ROM checksum");
}

impl Drives {
    /// Two floppy drives (numbers 1 and 2) followed by the fixed disks.
    pub fn new() -> Self {
        let mut d = Drives::default();
        d.list.push(Drive { image: None, floppy: true, record: 0, announce: false });
        d.list.push(Drive { image: None, floppy: true, record: 0, announce: false });
        d
    }

    pub fn add_fixed(&mut self, image: Image) {
        self.list.push(Drive { image: Some(image), floppy: false, record: 0, announce: false });
    }

    /// Drive numbers 1 and 2 are floppies; fixed disks start at 5.
    fn number(index: usize) -> u32 {
        if index < 2 { index as u32 + 1 } else { index as u32 + 3 }
    }

    fn index(&self, number: u16) -> Option<usize> {
        (0..self.list.len()).find(|&i| Self::number(i) == number as u32)
    }

    /// The disk in a floppy drive, also when it has to wait for Mac OS.
    pub fn floppy(&self, i: usize) -> Option<&Image> {
        self.list[i].image.as_ref().or(self.later[i].as_ref())
    }

    pub fn request(&mut self, r: Request) {
        self.result = None;
        self.requests.push_back(r);
    }

    /// The Mac forgot all about its drives.
    pub fn machine_reset(&mut self) {
        self.requests.clear();
        self.up = false;
        for d in &mut self.list {
            d.record = 0;
            d.announce = false;
        }
    }
}

impl Cpu<Hw> {
    pub(crate) fn poke(&mut self, a: u32, n: u8, v: u32) {
        let _ = self.write(a, n, v);
    }

    pub(crate) fn peek(&mut self, a: u32, n: u8) -> u32 {
        self.read(a, n).unwrap_or(0)
    }

    /// Fill in the drive status record from the current image.
    fn update_record(&mut self, i: usize) {
        let d = &self.bus.drives.list[i];
        let a = d.record;
        if a == 0 {
            return;
        }
        let (floppy, disk) = (d.floppy, d.image.as_ref().map(|m| (m.blocks, m.read_only)));
        let (blocks, read_only) = disk.unwrap_or((1600, false));
        self.poke(a + 2, 1, if read_only { 0x80 } else { 0 });
        // Disk in place: 1 = ejectable, 8 = fixed.
        self.poke(a + 3, 1, if disk.is_none() { 0 } else if floppy { 1 } else { 8 });
        self.poke(a + 4, 1, 1); // drive installed
        self.poke(a + 5, 1, 0xFF); // double-sided
        self.poke(a + 10, 2, !floppy as u32); // size field has two words
        if floppy {
            self.poke(a + 18, 1, 0xFF);
            self.poke(a + 19, 1, 0);
        } else {
            self.poke(a + 18, 2, blocks & 0xFFFF);
            self.poke(a + 20, 2, blocks >> 16);
        }
    }

    /// Insert a floppy in the first or second drive.
    pub fn insert_floppy(&mut self, i: usize, image: Image) {
        if !self.bus.drives.up && !image.bootable {
            self.bus.drives.later[i] = Some(image);
            return;
        }
        let d = &mut self.bus.drives.list[i];
        d.image = Some(image);
        d.announce = true;
        self.update_record(i);
    }

    /// Service one of the 0x71nn opcodes of the driver.
    pub fn disk_service(&mut self, n: u8) {
        let (pb, dce) = (self.a[0], self.a[1]);
        self.d[0] = match n {
            1 => {
                let i = self.d[0] as usize;
                match self.bus.drives.list.get_mut(i) {
                    Some(d) => {
                        d.record = pb;
                        // The start-up code looks at drives that hold a disk
                        // by itself; the others are announced later.
                        d.announce = d.image.is_some();
                        self.update_record(i);
                        Drives::number(i)
                    }
                    None => 0,
                }
            }
            2 => self.disk_prime(pb, dce) as u32,
            3 => self.disk_control(pb) as u32,
            4 => self.disk_status(pb) as u32,
            5 => {
                self.bus.drives.up = true;
                for i in 0..2 {
                    if let Some(image) = self.bus.drives.later[i].take() {
                        self.insert_floppy(i, image);
                    }
                }
                let drives = &mut self.bus.drives;
                match drives.list.iter().position(|d| d.announce) {
                    Some(i) => {
                        drives.list[i].announce = false;
                        Drives::number(i)
                    }
                    None => match drives.requests.pop_front() {
                        Some(Request::Depth(bits)) => 1 << 16 | bits as u32,
                        Some(Request::Eject(i)) => 2 << 16 | Drives::number(i),
                        Some(Request::ShutDown) => 3 << 16,
                        None => 0,
                    },
                }
            }
            6 => {
                self.bus.drives.result = Some(self.d[0] as i16);
                0
            }
            _ => 0,
        };
    }

    fn disk_prime(&mut self, pb: u32, dce: u32) -> i16 {
        self.poke(pb + 40, 4, 0);
        let number = self.peek(pb + 22, 2) as u16;
        let Some(i) = self.bus.drives.index(number) else {
            return NS_DRV_ERR;
        };
        let buf = self.peek(pb + 32, 4);
        let count = self.peek(pb + 36, 4);
        let pos = self.peek(dce + 16, 4);
        let write = self.peek(pb + 7, 1) == 3;
        let Some(m) = self.bus.drives.list[i].image.as_ref() else {
            return OFF_LIN_ERR;
        };
        if (pos | count) & 511 != 0 {
            return PARAM_ERR;
        }
        if pos as u64 + count as u64 > m.blocks as u64 * 512 {
            return PARAM_ERR;
        }
        if write && m.read_only {
            return W_PR_ERR;
        }
        let mut data = vec![0; count as usize];
        let words = count / 4;
        if write {
            for (k, w) in data.chunks_mut(4).enumerate() {
                let Ok(v) = self.read(buf + 4 * k as u32, 4) else { return IO_ERR };
                w.copy_from_slice(&v.to_be_bytes());
            }
        }
        let m = self.bus.drives.list[i].image.as_mut().unwrap();
        let r = if write { m.write(pos as u64, &data) } else { m.read(pos as u64, &mut data) };
        if r.is_err() {
            return IO_ERR;
        }
        if !write {
            for (k, w) in data.chunks(4).enumerate() {
                let v = u32::from_be_bytes(w.try_into().unwrap());
                if self.write(buf + 4 * k as u32, 4, v).is_err() {
                    return IO_ERR;
                }
            }
        }
        self.cycles += words as u64;
        self.bus.drives.activity += 1;
        self.poke(pb + 40, 4, count);
        self.poke(dce + 16, 4, pos + count);
        0
    }

    fn disk_control(&mut self, pb: u32) -> i16 {
        let code = self.peek(pb + 26, 2);
        if code == 1 {
            return 0;
        }
        let number = self.peek(pb + 22, 2) as u16;
        let Some(i) = self.bus.drives.index(number) else {
            return NS_DRV_ERR;
        };
        match code {
            5 => 0, // verify
            6 => {
                // Format: images are always formatted; just wipe the contents.
                let Some(m) = self.bus.drives.list[i].image.as_mut() else { return OFF_LIN_ERR };
                if m.read_only {
                    return W_PR_ERR;
                }
                let zero = [0; 512];
                for b in 0..m.blocks as u64 {
                    if m.write(b * 512, &zero).is_err() {
                        return IO_ERR;
                    }
                }
                0
            }
            7 => {
                if self.bus.drives.list[i].floppy {
                    self.bus.drives.list[i].image = None;
                    self.update_record(i);
                }
                0
            }
            8 | 9 => 0, // tag buffer, track cache
            23 => {
                // Drive kind: 1.44 MB floppy or a fixed SCSI disk.
                let kind = if self.bus.drives.list[i].floppy { 0x0004 } else { 0x0601 };
                self.poke(pb + 28, 4, if i == 1 { kind | 0x800 } else { kind });
                0
            }
            _ => CONTROL_ERR,
        }
    }

    fn disk_status(&mut self, pb: u32) -> i16 {
        let number = self.peek(pb + 22, 2) as u16;
        let Some(i) = self.bus.drives.index(number) else {
            return NS_DRV_ERR;
        };
        match self.peek(pb + 26, 2) {
            8 => {
                let a = self.bus.drives.list[i].record;
                for k in (0..22).step_by(2) {
                    let v = self.peek(a + k, 2);
                    self.poke(pb + 28 + k, 2, v);
                }
                0
            }
            _ => STATUS_ERR,
        }
    }
}
