#!/bin/sh
# Assembles the disk driver; needs binutils for m68k.
cd "$(dirname "$0")" || exit 1
m68k-linux-gnu-as -m68030 --register-prefix-optional -o /tmp/sony.o sony.s &&
	m68k-linux-gnu-objcopy -O binary /tmp/sony.o sony.bin
