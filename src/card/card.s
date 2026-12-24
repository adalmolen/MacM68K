| Declaration ROM of the NuBus video card: tables for the Slot Manager and the
| video driver. The opcodes 0x71nn call the emulator (see src/card.rs), which
| also fills in the video parameters and the checksum.
|
| Rebuild with src/driver/build.sh after a change.

	.set	SIntInstall, 0xA075
	.set	NewPtrSysClear, 0xA71E
	.set	jIODone, 0x8FC
	.set	JVBLTask, 0xD28
	.set	MARK, 0x4D36			| second word of a call from memory
	.set	ioTrap, 6
	.set	csCode, 26
	.set	dCtlSlot, 40

	.macro	offs id, to			| list entry that points to data
	.set	at, .
	.byte	\id, (\to - at) >> 16 & 255, (\to - at) >> 8 & 255, (\to - at) & 255
	.endm
	.macro	data id, value
	.long	(\id << 24) + \value
	.endm
	.macro	last
	.long	0xFF000000
	.endm

| Filled in by the emulator: six blocks of 46 bytes, for 1 to 32 bits.
params:	.space	6 * 46

directory:
	offs	1, board
	offs	0x80, video
	last

board:	offs	1, boardtype
	offs	2, boardname
	data	32, 0x6830
	offs	36, vendor
	last
boardtype:
	.word	1, 0, 0, 0
boardname:
	.asciz	"MacM68K True Colour Display Card"
	.even
vendor:	offs	1, vendorid
	offs	3, revision
	last
vendorid:
	.asciz	"MacM68K"
	.even
revision:
	.asciz	"1.0"
	.even

video:	offs	1, videotype
	offs	2, videoname
	offs	4, drivers
	data	7, 6				| open at start, 32-bit address
	data	8, 1
	offs	10, base
	offs	11, length
	offs	0x80, mode0
	offs	0x81, mode1
	offs	0x82, mode2
	offs	0x83, mode3
	offs	0x84, mode4
	offs	0x85, mode5
	last
videotype:
	.word	3, 1, 1, 0x6830
videoname:
	.asciz	"Display_Video_MacM68K"
	.even
base:	.long	0
length:	.long	0x400000

	.macro	mode n, kind
	offs	1, params + 46 * \n
	data	3, 1
	data	4, \kind
	last
	.endm
mode0:	mode	0, 0
mode1:	mode	1, 0
mode2:	mode	2, 0
mode3:	mode	3, 0
mode4:	mode	4, 2
mode5:	mode	5, 2

drivers:
	offs	2, driver
	last

driver:	.long	driverend - driver
drv:	.word	0x4C00				| locked; control, status
	.word	0, 0, 0
	.word	open-drv, 0, ctl-drv, stat-drv, close-drv
	.byte	22
	.ascii	".Display_Video_MacM68K"
	.even

open:	movem.l	%d1/%a0-%a2,-(%sp)
	moveq	#16,%d0				| interrupt queue element
	.word	NewPtrSysClear
	bne	1f
	move.w	#6,4(%a0)			| type: slot interrupt
	lea	vblank(%pc),%a2
	move.l	%a2,8(%a0)
	moveq	#0,%d0
	move.b	dCtlSlot(%a1),%d0
	move.l	%d0,12(%a0)			| parameter: the slot
	.word	SIntInstall
	bne	1f
	.word	0x7110, MARK				| switch the interrupt on
	moveq	#0,%d0
1:	movem.l	(%sp)+,%d1/%a0-%a2
	rts

vblank:	.word	0x7111, MARK				| acknowledge
	move.l	%a1,%d0
	movea.l	JVBLTask,%a0
	jsr	(%a0)
	moveq	#1,%d0				| serviced
	rts

close:	.word	0x7112, MARK				| interrupt off
	moveq	#0,%d0
	rts

ctl:
	.word	0x7113, MARK
	bra	done
stat:	.word	0x7114, MARK
done:	cmpi.w	#1,csCode(%a0)			| KillIO returns directly
	beq	1f
	btst	#1,ioTrap(%a0)			| so does an immediate call
	bne	1f
	move.l	jIODone,-(%sp)
1:	rts
	.even
driverend:

	.balign	4
	offs	0, directory			| format block
	.long	romend - params			| length
	.long	0				| checksum
	.byte	1, 1
	.long	0x5A932BC7
	.byte	0, 0x0F				| all four byte lanes
romend:
