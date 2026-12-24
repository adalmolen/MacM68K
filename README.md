# MacM68K: a colour Macintosh with a Motorola 68030

MacM68K recreates a Macintosh IIci from 1989: a 25 MHz Motorola 68030 with a
68882 maths coprocessor, 32 MB of memory and a colour screen of 640x480 in
256 colours. You start your own Mac OS on it, such as System 7.5, and run the
programs and games of those days.

It is a self-contained program written in Rust with the help of Claude.ai.
There is no Basilisk II, Mini vMac, MAME or any other emulator inside: the
processor, the coprocessor, the chips and the disk driver are all written
from scratch.

## What you need

MacM68K comes without software from Apple. You bring two files yourself:

1. **The ROM of a Macintosh IIci**: a file of 512 KB (524,288 bytes) that
   starts with the ID `368CADFE`. ROMs of other Macs do not work.
2. **A hard disk image with Mac OS** for 68k Macs, such as System 7.0 to 7.6.

## Ready to run

There is nothing to install or build. Get the package for your computer from
the [latest release](https://github.com/adalmolen/MacM68K/releases/latest).

* **macOS** (Apple Silicon and Intel, macOS 11 or newer): unzip
  `macm68k-macos-universal.zip` and drag **MacM68K** to Applications. The app
  is not registered with Apple, so the first time macOS will not simply open
  it. Right-click (or Control-click) the app, choose **Open** and then
  **Open** again. If that does not work, go to System Settings > Privacy &
  Security and click **Open Anyway**. After that it starts with a normal
  double-click.
* **Windows** (10 and 11, 64-bit): unzip `macm68k-windows-x64.zip` and
  double-click `macm68k.exe`. If Windows SmartScreen shows a warning, click
  **More info** and then **Run anyway**.
* **Linux** (x86_64 or ARM64, any distribution from about 2014 onwards):
  unpack `macm68k-linux-x86_64.tar.gz` (or `-arm64`) and run `./macm68k`. It
  works with X11 and Wayland, and uses ALSA for sound.

The first time, MacM68K asks for the ROM file and the hard disk image. Then
click **Start the Mac**. It remembers your choice.

> **Keep a copy of your hard disk image.** The Mac writes to the file that
> you choose, just as it did to its own hard disk.

## The window

The bar below the picture shows, from left to right:

* **1** and **2**: the two disk drives. Click an empty drive to insert a disk
  image, and click a filled drive to eject it. A drive takes images of any
  size, so also a game of 5 MB in one file.
* **Colours**: click to switch between 2, 4, 16 and 256 colours. Some games
  want a certain number: Space Quest III for the Mac only runs in 2 or 16
  colours.
* **F12 menu**: opens the menu, as the F12 key does (Fn+F12 on many Macs).
  The light next to it shows that a disk is in use.

The menu also lets you choose the hard disks, the screen, the amount of memory
and the sound volume, and restart or switch off the Mac.

## A larger screen

For desktop publishing, choose another **Screen** in the menu and restart the
Mac. The Mac then has a video card instead of its built-in video: 640x480,
832x624, 1024x768 or 1152x870 pixels in up to 32,768 or 16.7 million colours.

## Memory

Mac OS uses more than 8 MB only when **32-Bit Addressing** is on in the
control panel Memory. Many games from before 1991, such as Space Quest III, do
not work with it, so it is off at first.

When you close the window, MacM68K shuts down the Mac properly, so that its
disks stay in good order. Save your work first: programs are not asked to do
that.

## Keyboard and mouse

The pointer of the Mac follows your own mouse. A click on the picture is a
click in the Mac.

| Mac | Keyboard of a Mac | Keyboard of a PC |
|---|---|---|
| Command (⌘) | Command | Alt |
| Option | Option | Windows key |
| Control | Control | Ctrl |

macOS and Windows keep a few combinations for themselves, such as
Command-Tab and Alt+F4.

## Disk images

These kinds of images work:

* a bare HFS volume (`.dsk`, `.img`, `.hfs`, ...), for floppies and hard disks;
* a whole hard disk with an Apple partition map; the first HFS partition is
  used;
* DiskCopy 4.2 images of floppies.

An image that you may not write to is a locked disk in the Mac.

## What is emulated

| Component | Emulation |
|---|---|
| Processor | Motorola 68030 at 25 MHz with its memory management unit |
| Coprocessor | Motorola 68882, with 80-bit extended precision |
| Memory | 8, 20, 32, 80 or 128 MB |
| Video | Built-in video, 640x480 in 2, 4, 16 or 256 colours |
| Video card | NuBus card of our own design with 4 MB, up to 1152x870 in 16.7 million colours |
| Sound | Apple Sound Chip, with samples and wavetable voices |
| Disks | Two drives for exchangeable images and two hard disks |
| Keyboard, mouse | Apple Desktop Bus |
| Clock | Battery-backed settings; the time comes from your own computer. Sierra games that hang on a real Mac with a date after September 1993 keep working |

Not there yet: a CD-ROM drive, a folder shared with your own computer,
printing and a network.

The processor is tested with the SingleStepTests suite for the 68000.

## The MacM68K folder

Your settings are in the folder `MacM68K` in your home folder:

* `macm68k.toml`: the choices from the menu, as readable text.
* `pram.bin`: the battery-backed memory of the Mac, with for example the
  number of colours and the volume. Delete it to go back to the defaults.

A ROM file in this folder is found automatically.

## Starting from the command line

```
macm68k [IMAGE...] [--rom FILE] [--disk IMAGE] [--memory MB]
        [--screen WxH]
```

`IMAGE` goes into a disk drive. `macm68k --help` shows all options, also
those to run the Mac without a window for tests.

## Building it yourself

Install [Rust](https://rustup.rs). On Linux you also need `libasound2-dev`
and `pkg-config`.

```bash
cargo test --release --no-default-features
cargo build --release
```

## Contributing

Bug reports, ideas and pull requests are welcome; see
[CONTRIBUTING.md](CONTRIBUTING.md). Please never attach ROMs or disk images.

## Licence

MacM68K is free software under the GNU General Public License v3.0 (see
`LICENSE`); `THIRD_PARTY.md` lists the parts by others. Apple, Macintosh and
Mac OS are trademarks of Apple Inc. MacM68K has nothing to do with Apple.
