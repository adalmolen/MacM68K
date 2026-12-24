| Disk driver that replaces ".Sony" in the ROM. It keeps the Mac side of the
| work (drive queue, events, completion); the opcodes 0x71nn call the emulator.
|
| Rebuild with src/driver/build.sh after a change.

	.set	NewPtrSysClear, 0xA71E
	.set	AddDrive, 0xA04E
	.set	PostEvent, 0xA02F
	.set	UnmountVol, 0xA00E
	.set	Eject, 0xA017
	.set	ShutDown, 0xA895
	.set	PaletteDispatch, 0xAAA2
	.set	SonyVars, 0x134
	.set	MainDevice, 0x8A4
	.set	jIODone, 0x8FC
	.set	ioTrap, 6
	.set	csCode, 26

drv:
	.word	0x6F00			| locked; read, write, control, status, time
	.word	30			| ticks between accRun calls
	.word	0, 0
	.word	open-drv, prime-drv, control_-drv, status_-drv, close-drv
	.byte	5
	.ascii	".Sony"
	.even

open:
	movem.l	%d3/%a0-%a1,-(%sp)
	move.l	#512,%d0
	.word	NewPtrSysClear
	move.l	%a0,SonyVars
	moveq	#0,%d3
1:	moveq	#32,%d0			| drive status record with queue element
	.word	NewPtrSysClear
	move.l	%d3,%d0
	.word	0x7101			| fill record A0 of drive index D0
	tst.w	%d0
	beq	2f			| D0 = drive number, 0 = no more drives
	swap	%d0
	move.w	#-5,%d0
	addq.l	#6,%a0
	.word	AddDrive
	addq.l	#1,%d3
	bra	1b
2:	moveq	#0,%d0
	movem.l	(%sp)+,%d3/%a0-%a1
	rts

prime:
	.word	0x7102			| transfer; result in D0
	bra	done

control_:
	cmpi.w	#65,csCode(%a0)
	beq	accrun
	.word	0x7103
	cmpi.w	#1,csCode(%a0)		| KillIO always returns directly
	bne	done
	rts

accrun:
	movem.l	%d1-%d2/%a0-%a2,-(%sp)
next:	.word	0x7105			| D0 = request; the high word is its kind
	tst.l	%d0
	beq	idle
	move.l	%d0,%d1
	swap	%d1
	subq.w	#1,%d1
	beq	depth
	subq.w	#1,%d1
	beq	eject
	subq.w	#1,%d1
	beq	off
	movea.w	#7,%a0			| kind 0: disk inserted in drive D0
	.word	PostEvent
	bra	next

depth:	clr.w	-(%sp)			| kind 1: D0 bits per pixel
	move.l	MainDevice,-(%sp)
	move.w	%d0,-(%sp)
	move.w	#1,-(%sp)
	move.w	#1,-(%sp)
	move.w	#0x0A13,%d0		| SetDepth
	.word	PaletteDispatch
	move.w	(%sp)+,%d0
	bra	report

eject:	lea	-64(%sp),%sp		| kind 2: put away the disk in drive D0
	movea.l	%sp,%a0
	clr.l	12(%a0)			| no completion routine
	clr.l	18(%a0)			| no name
	move.w	%d0,22(%a0)
	.word	UnmountVol
	tst.w	%d0
	beq	1f
	cmpi.w	#-35,%d0		| no such volume: an unreadable disk
	bne	2f
1:	movea.l	%sp,%a0
	.word	Eject
2:	lea	64(%sp),%sp
report:	.word	0x7106			| result in D0
	bra	next

off:	move.w	#1,-(%sp)		| kind 3: shut down and switch off
	.word	ShutDown

idle:	movem.l	(%sp)+,%d1-%d2/%a0-%a2
	moveq	#0,%d0
	bra	done

status_:
	.word	0x7104

done:
	btst	#1,ioTrap(%a0)		| immediate call?
	bne	1f
	move.l	jIODone,-(%sp)
1:	rts

close:
	moveq	#-24,%d0
	rts
