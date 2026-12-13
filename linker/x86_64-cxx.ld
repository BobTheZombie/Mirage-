/* Experimental C++ ring-3 ELF. Keep C and Rust boot linker scripts unchanged. */
OUTPUT_FORMAT(elf64-x86-64)
OUTPUT_ARCH(i386:x86-64)
ENTRY(_start)
PHDRS
{
    text PT_LOAD FLAGS(5);
    rodata PT_LOAD FLAGS(4);
    data PT_LOAD FLAGS(6);
    tls PT_TLS FLAGS(4);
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
    .eh_frame : ALIGN(8) {
        KEEP(*(.eh_frame .eh_frame.*))
    } :rodata
    . = ALIGN(4096);
    .data : {
        *(.data .data.* .sdata .sdata.*)
        *(.got .got.*)
        BYTE(0)
    } :data
    .preinit_array : ALIGN(8) {
        __preinit_array_start = .;
        KEEP(*(.preinit_array .preinit_array.*))
        __preinit_array_end = .;
    } :data
    .init_array : ALIGN(8) {
        __init_array_start = .;
        KEEP(*(SORT_BY_INIT_PRIORITY(.init_array.*)))
        KEEP(*(.init_array))
        __init_array_end = .;
    } :data
    .fini_array : ALIGN(8) {
        __fini_array_start = .;
        KEEP(*(SORT_BY_INIT_PRIORITY(.fini_array.*)))
        KEEP(*(.fini_array))
        __fini_array_end = .;
    } :data
    /* Reject old constructor lists rather than silently omit initialization.
       The selected cross compiler must use init/fini arrays. */
    .legacy_init : { *(.ctors .ctors.* .dtors .dtors.* .init .fini) } :data
    ASSERT(SIZEOF(.legacy_init) == 0, "C++ runtime requires init/fini array objects")
    /* Variant II static TLS: align the template's beginning to a page,
     * and force at least 16-byte PT_TLS alignment. GCC/ld local-exec
     * offsets are relative to the rounded end of this image (FS base). */
    . = ALIGN(4096);
    .tdata : ALIGN(16) {
        *(.tdata .tdata.* .gnu.linkonce.td.*)
    } :data :tls
    .tbss (NOLOAD) : ALIGN(16) {
        *(.tbss .tbss.* .gnu.linkonce.tb.*)
        *(.tcommon)
    } :data :tls
    __mirage_tls_start = ADDR(.tdata);
    __mirage_tls_filesz = SIZEOF(.tdata);
    __mirage_tls_align = MAX(16, MAX(ALIGNOF(.tdata), ALIGNOF(.tbss)));
    __mirage_tls_memsz = SIZEOF(.tbss) != 0 ?
        ADDR(.tbss) + SIZEOF(.tbss) - ADDR(.tdata) : SIZEOF(.tdata);
    __mirage_tls_span = ALIGN(__mirage_tls_memsz, __mirage_tls_align);
    . = MAX(., ADDR(.tdata) + __mirage_tls_memsz);
    .bss (NOLOAD) : ALIGN(16) {
        *(.bss .bss.* .sbss .sbss.*)
        *(COMMON)
    } :data
    /DISCARD/ : {
        *(.eh_frame_hdr)
        *(.note .note.* .comment)
    }
    ASSERT(__mirage_tls_align <= 4096, "TLS alignment exceeds native page alignment")
    ASSERT(__mirage_tls_span <= 1024 * 1024, "static TLS exceeds native 1 MiB limit")
    ASSERT(. < 0x80000000, "userspace image exceeds small code model")
}
