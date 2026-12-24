#!/bin/sh
# Assembles the disk driver and the ROM of the video card; needs binutils for
# m68k.
cd "$(dirname "$0")/.." || exit 1
set -e
for f in driver/sony card/card; do
	m68k-linux-gnu-as -m68030 --register-prefix-optional -o /tmp/driver.o $f.s
	m68k-linux-gnu-objcopy -O binary /tmp/driver.o $f.bin
done
