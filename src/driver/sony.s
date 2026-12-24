| Disk driver that replaces ".Sony" in the ROM. It keeps the Mac side of the
| work (drive queue, events, completion); the opcodes 0x71nn call the emulator.
|
| Rebuild with src/driver/build.sh after a change.

	.set	NewPtrSysClear, 0xA71E
	.set	AddDrive, 0xA04E
	.set	PostEvent, 0xA02F
	.set	SonyVars, 0x134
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
	beq.s	2f			| D0 = drive number, 0 = no more drives
	swap	%d0
	move.w	#-5,%d0
	addq.l	#6,%a0
	.word	AddDrive
	addq.l	#1,%d3
	bra.s	1b
2:	moveq	#0,%d0
	movem.l	(%sp)+,%d3/%a0-%a1
	rts

prime:
	.word	0x7102			| transfer; result in D0
	bra.s	done

control_:
	cmpi.w	#65,csCode(%a0)
	beq.s	accrun
	.word	0x7103
	cmpi.w	#1,csCode(%a0)		| KillIO always returns directly
	bne.s	done
	rts

accrun:
	movem.l	%d1-%d2/%a0-%a2,-(%sp)
1:	.word	0x7105			| D0 = drive with a new disk, or 0
	tst.l	%d0
	beq.s	2f
	movea.w	#7,%a0			| disk inserted event
	.word	PostEvent
	bra.s	1b
2:	movem.l	(%sp)+,%d1-%d2/%a0-%a2
	moveq	#0,%d0
	bra.s	done

status_:
	.word	0x7104

done:
	btst	#1,ioTrap(%a0)		| immediate call?
	bne.s	1f
	move.l	jIODone,-(%sp)
1:	rts

close:
	moveq	#-24,%d0
	rts
