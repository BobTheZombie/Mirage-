/* ELF entry has no return address. Establish SysV call alignment before
 * entering any compiler-generated Rust code. Keep the kernel's process-entry
 * stack layout intact for other ELF programs (including libmirage crt0).
 */
.section .text._start,"ax",@progbits
.global _start
.type _start,@function
_start:
    cld
    xor ebp, ebp
    and rsp, -16
    call __mirage_rust_start
    ud2
.size _start, .-_start
