ENTRY(_start)
PHDRS {
    text PT_LOAD FLAGS(5);
    data PT_LOAD FLAGS(6);
}
SECTIONS {
    . = 0x40000000;
    .text : ALIGN(4096) {
        KEEP(*(.text.entry))
        *(.text .text.*)
        *(.rodata .rodata.*)
    } :text
    .bss 0x40001000 : {
        *(.bss .bss.*)
        *(COMMON)
    } :data
    /DISCARD/ : { *(.eh_frame*) *(.comment*) }
}
