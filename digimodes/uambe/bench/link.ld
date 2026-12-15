MEMORY {
  FLASH (rx)  : ORIGIN = 0x08000000, LENGTH = 1024K
  RAM   (rwx) : ORIGIN = 0x20000000, LENGTH = 96K
}
SECTIONS {
  .text : {
    *(.text .text.*)
    *(.rodata .rodata.*)
    *(.glue_7) *(.glue_7t) *(.vfp11_veneer) *(.v4_bx)
  } > FLASH
  .data : {
    *(.data .data.*)
  } > RAM AT > FLASH
  .bss (NOLOAD) : {
    *(.bss .bss.* COMMON)
  } > RAM
  . = ALIGN(8);
  end = .;
  _end = .;
  __end__ = .;
  _estack = ORIGIN(RAM) + LENGTH(RAM);
  /DISCARD/ : { *(.ARM.exidx*) *(.comment) }
}
