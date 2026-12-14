/* Initial stack built by src/kernel/elf.rs: argc, argv[], NULL, envp[], NULL. */
.section .text.start,"ax",@progbits
.global _start
.type _start,@function
_start:
    xor %ebp,%ebp
    cld
    mov (%rsp),%rdi
    lea 8(%rsp),%rsi
    lea 16(%rsp,%rdi,8),%rdx
    mov %rdx,environ(%rip)
    /* Preserve argc, argv and envp across the SysV C initialization call. */
    mov %rdi,%r12
    mov %rsi,%r13
    mov %rdx,%r14
    and $-16,%rsp
    call __mirage_tls_startup
    mov %r12,%rdi
    mov %r13,%rsi
    call __mirage_init_progname
    /* C libraries may require constructors before any public API call. */
    call __mirage_run_init_arrays
    mov %r12,%rdi
    mov %r13,%rsi
    mov %r14,%rdx
    call main
    mov %eax,%edi
    call exit
    ud2
.size _start,.-_start
.global __mirage_signal_restorer
.type __mirage_signal_restorer,@function
__mirage_signal_restorer:
    mov $143,%eax
    syscall
    ud2
.size __mirage_signal_restorer,.-__mirage_signal_restorer
.section .note.GNU-stack,"",@progbits
