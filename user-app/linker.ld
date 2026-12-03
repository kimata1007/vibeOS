ENTRY(_start)
PHDRS {
    text PT_LOAD FLAGS(5);
}
SECTIONS {
    . = 0x40000000;
    .text : ALIGN(4096) {
        KEEP(*(.text.entry))
        *(.text .text.*)
        *(.rodata .rodata.*)
    } :text
    /DISCARD/ : { *(.eh_frame*) *(.comment*) }
}
