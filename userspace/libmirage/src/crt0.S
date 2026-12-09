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
    and $-16,%rsp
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
