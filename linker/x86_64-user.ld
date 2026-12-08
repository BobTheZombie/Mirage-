/* Static ring-3 ELF. Never inherit the higher-half kernel link layout. */
OUTPUT_FORMAT(elf64-x86-64)
OUTPUT_ARCH(i386:x86-64)
ENTRY(_start)
PHDRS
{
    text PT_LOAD FLAGS(5);
    rodata PT_LOAD FLAGS(4);
    data PT_LOAD FLAGS(6);
}
SECTIONS
{
    . = 0x00400000;
    .text : ALIGN(4096) {
        KEEP(*(.text._start))
        *(.text .text.*)
    } :text
    . = ALIGN(4096);
    .rodata : {
        *(.rodata .rodata.* .srodata .srodata.*)
        *(.gcc_except_table .gcc_except_table.*)
        BYTE(0)
    } :rodata
    . = ALIGN(4096);
    .data : {
        *(.data .data.* .sdata .sdata.*)
        *(.got .got.*)
        BYTE(0)
    } :data
    .bss (NOLOAD) : ALIGN(16) {
        *(.bss .bss.* .sbss .sbss.*)
        *(COMMON)
    } :data
    /DISCARD/ : {
        *(.eh_frame .eh_frame.* .eh_frame_hdr)
        *(.note .note.* .comment)
    }
    ASSERT(. < 0x80000000, "userspace image exceeds small code model")
}
