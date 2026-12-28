    .macro PUSH_SCRATCH
        push rax
        push rcx
        push rdx
        push rsi
        push rdi
        push r8
        push r9
        push r10
        push r11
    .endm

    .macro POP_SCRATCH
        pop r11
        pop r10
        pop r9
        pop r8
        pop rdi
        pop rsi
        pop rdx
        pop rcx
        pop rax
    .endm

    .macro ISR_NOERR name, vector
    .global \name
    .type \name,@function
\name:
        push 0
        push \vector
        jmp __mirage_interrupt_entry
    .endm

    .macro ISR_ERR name, vector
    .global \name
    .type \name,@function
\name:
        push \vector
        jmp __mirage_interrupt_entry
    .endm

    ISR_NOERR __mirage_isr_divide_error, 0
    ISR_NOERR __mirage_isr_debug, 1
    ISR_NOERR __mirage_isr_non_maskable, 2
    ISR_NOERR __mirage_isr_breakpoint, 3
    ISR_NOERR __mirage_isr_overflow, 4
    ISR_NOERR __mirage_isr_bound_range, 5
    ISR_NOERR __mirage_isr_invalid_opcode, 6
    ISR_NOERR __mirage_isr_device_not_available, 7
    ISR_ERR   __mirage_isr_double_fault, 8
    ISR_ERR   __mirage_isr_invalid_tss, 10
    ISR_ERR   __mirage_isr_segment_not_present, 11
    ISR_ERR   __mirage_isr_stack_segment_fault, 12
    /* Only two exact, kernel-mode optional-MSR instruction sites may
       recover from #GP(0). Every other #GP follows the original path.
       No global probe flag or user-controlled exception-table entry. */
    .global __mirage_isr_general_protection
    .type __mirage_isr_general_protection,@function
__mirage_isr_general_protection:
    push rax
    cmp qword ptr [rsp + 8], 0 /* error code */
    jne .Lgp_normal
    test byte ptr [rsp + 24], 3 /* saved CS */
    jnz .Lgp_normal
    lea rax, [rip + .Ltry_rdmsr]
    cmp [rsp + 16], rax /* saved RIP */
    je .Lgp_read_fix
    lea rax, [rip + .Ltry_wrmsr]
    cmp [rsp + 16], rax
    jne .Lgp_normal
    lea rax, [rip + .Ltry_wrmsr_fail]
    jmp .Lgp_fix
.Lgp_read_fix:
    lea rax, [rip + .Ltry_rdmsr_fail]
.Lgp_fix:
    mov [rsp + 16], rax
    pop rax
    add rsp, 8
    iretq
.Lgp_normal:
    pop rax
    push 13
    jmp __mirage_interrupt_entry

    .global __mirage_try_rdmsr
    .type __mirage_try_rdmsr,@function
__mirage_try_rdmsr:
    mov ecx, edi
.Ltry_rdmsr:
    rdmsr
    shl rdx, 32
    or rax, rdx
    mov [rsi], rax
    mov eax, 1
    ret
.Ltry_rdmsr_fail:
    xor eax, eax
    ret

    .global __mirage_try_wrmsr
    .type __mirage_try_wrmsr,@function
__mirage_try_wrmsr:
    mov ecx, edi
    mov eax, esi
    mov rdx, rsi
    shr rdx, 32
.Ltry_wrmsr:
    wrmsr
    mov eax, 1
    ret
.Ltry_wrmsr_fail:
    xor eax, eax
    ret

    ISR_ERR   __mirage_isr_page_fault, 14
    ISR_NOERR __mirage_isr_x87, 16
    ISR_ERR   __mirage_isr_alignment_check, 17
    ISR_NOERR __mirage_isr_machine_check, 18
    ISR_NOERR __mirage_isr_simd, 19
    ISR_NOERR __mirage_isr_virtualization, 20
    ISR_NOERR __mirage_isr_timer, 32
    ISR_NOERR __mirage_isr_irq1, 33
    ISR_NOERR __mirage_isr_irq2, 34
    ISR_NOERR __mirage_isr_irq3, 35
    ISR_NOERR __mirage_isr_irq4, 36
    ISR_NOERR __mirage_isr_irq5, 37
    ISR_NOERR __mirage_isr_irq6, 38
    ISR_NOERR __mirage_isr_irq7, 39
    ISR_NOERR __mirage_isr_irq8, 40
    ISR_NOERR __mirage_isr_irq9, 41
    ISR_NOERR __mirage_isr_irq10, 42
    ISR_NOERR __mirage_isr_irq11, 43
    ISR_NOERR __mirage_isr_irq12, 44
    ISR_NOERR __mirage_isr_irq13, 45
    ISR_NOERR __mirage_isr_irq14, 46
    ISR_NOERR __mirage_isr_irq15, 47
    ISR_NOERR __mirage_isr_syscall_trap, 128
    ISR_NOERR __mirage_isr_ap_dispatch_timer, 226
    ISR_NOERR __mirage_isr_mtss_wake, 229
    ISR_NOERR __mirage_isr_kernel_worker_done, 230
    ISR_NOERR __mirage_isr_nvme_completion, 228

    .section .text
    .global __mirage_interrupt_entry
    .type __mirage_interrupt_entry,@function
__mirage_interrupt_entry:
        cld
        sub rsp, 216

        /* CpuContext register area: keep in sync with src/kernel/thread.rs. */
        mov [rsp + 0], rax
        mov [rsp + 8], rbx
        mov [rsp + 16], rcx
        mov [rsp + 24], rdx
        mov [rsp + 32], rsi
        mov [rsp + 40], rdi
        mov [rsp + 48], rbp
        mov [rsp + 56], r8
        mov [rsp + 64], r9
        mov [rsp + 72], r10
        mov [rsp + 80], r11
        mov [rsp + 88], r12
        mov [rsp + 96], r13
        mov [rsp + 104], r14
        mov [rsp + 112], r15

        /* Hardware/software interrupt frame above the CpuContext frame. */
        mov rax, [rsp + 216 + 16]
        mov [rsp + 120], rax
        mov rax, [rsp + 216 + 24]
        mov [rsp + 128], rax
        mov [rsp + 208], rax
        and qword ptr [rsp + 208], 3
        /* Native SYSCALL has already swapped GS. Other ring-3 traps must do it here. */
        cmp qword ptr [rsp + 208], 3
        jne 8f
        cmp qword ptr [rsp + 216 + 8], 0x5cca11
        je 8f
        swapgs
8:
        mov rax, [rsp + 216 + 32]
        mov [rsp + 136], rax
        mov rax, [rsp + 216 + 40]
        mov [rsp + 144], rax
        mov rax, [rsp + 216 + 48]
        mov [rsp + 152], rax
        mov rax, [rsp + 216 + 0]
        mov [rsp + 192], rax
        mov rax, [rsp + 216 + 8]
        mov [rsp + 200], rax

        mov rax, fs
        mov [rsp + 160], rax
        mov rax, gs
        mov [rsp + 168], rax

        mov ecx, 0xc0000100
        rdmsr
        shl rdx, 32
        or rax, rdx
        mov [rsp + 176], rax

        cmp qword ptr [rsp + 208], 3
        jne 1f
        mov ecx, 0xc0000102
        jmp 2f
1:
        mov ecx, 0xc0000101
2:
        rdmsr
        shl rdx, 32
        or rax, rdx
        mov [rsp + 184], rax

        /* Save FP state before any compiled Rust runs. Keep CpuContext
           at its original address and align the call stack explicitly. */
        mov rbx, rsp
        /* Choose the format from the current CPU's state, not just the
           BSP policy. R12 is already saved in CpuContext and callee-saved
           across the Rust callback. Preserve the exact old FXSAVE path. */
        xor r12d,r12d
        cmp qword ptr [rip+__mirage_xstate_mask],0
        je .Ltrap_fxsave
        mov rax,cr4
        test rax,0x40000
        jz .Ltrap_fxsave
        mov r12d,1
        and rsp,-64
        sub rsp,832
        /* XSAVE does not initialize all reserved header bytes. */
        mov rdi, rsp
        xor eax, eax
        mov ecx, 104
        rep stosq
        mov eax, 7
        xor edx, edx
        xsave64 [rsp]
        jmp .Ltrap_fp_saved
.Ltrap_fxsave:
        and rsp,-16
        sub rsp,512
        fxsave64 [rsp]
.Ltrap_fp_saved:
        /* Do not execute kernel Rust with user-controlled FP exception masks. */
        fninit
        sub rsp, 16
        mov dword ptr [rsp], 0x1f80
        ldmxcsr [rsp]
        add rsp, 16
        mov rdi, rbx
        /* Kernel-mode traps may precede per-CPU GS initialization. */
        mov rsi, -1
        xor edx, edx
        cmp qword ptr [rbx + 208], 3
        jne 9f
        mov rsi, gs:[24]
        mov rdx, gs:[32]
9:
        call __mirage_arch_save_trap_frame

        /* Ring-0 unwind is permitted only for a registered kernel-worker
           context explicitly saved by the Rust callback (return value 1). */
        cmp qword ptr [rbx + 208], 3
        je .Luser_unwind_check
        test rax,rax
        jnz 3f
        jmp 4f
.Luser_unwind_check:
        mov rax, [rbx + 192]
        cmp rax, 32
        je 3f
        cmp rax, 128
        je 3f
        cmp rax, 226
        je 3f
        cmp rax, 13
        je 3f
        cmp rax, 14
        jne 4f
3:
        mov rax, gs:[16]
        test rax, rax
        je 4f
        mov qword ptr gs:[16], 0
        mov rdi, gs:[40]
        test rdi, rdi
        jz 7f
        mov rsi, rsp
        mov ecx, 64
        test r12d,r12d
        jz .Lcopy_fx
        mov ecx,104
.Lcopy_fx:
        rep movsq
        mov r9, gs:[48]
        test r12d,r12d
        jz .Lkernel_fxrestore
        mov r8,rax
        mov eax,7
        xor edx,edx
        xrstor64 [r9]
        mov rax,r8
        jmp 7f
.Lkernel_fxrestore:
        fxrstor64 [r9]
7:
        mov rsp, rax
        pop r15
        pop r14
        pop r13
        pop r12
        pop rbp
        pop rbx
        popfq
        ret

4:
        test r12d,r12d
        jz .Ltrap_fxrestore
        mov eax,7
        xor edx,edx
        xrstor64 [rsp]
        jmp .Ltrap_fp_restored
.Ltrap_fxrestore:
        fxrstor64 [rsp]
.Ltrap_fp_restored:
        mov rsp, rbx
        cmp qword ptr [rsp + 208], 3
        jne 5f
        swapgs
5:
        mov rax, [rsp + 0]
        mov rbx, [rsp + 8]
        mov rcx, [rsp + 16]
        mov rdx, [rsp + 24]
        mov rsi, [rsp + 32]
        mov rdi, [rsp + 40]
        mov rbp, [rsp + 48]
        mov r8,  [rsp + 56]
        mov r9,  [rsp + 64]
        mov r10, [rsp + 72]
        mov r11, [rsp + 80]
        mov r12, [rsp + 88]
        mov r13, [rsp + 96]
        mov r14, [rsp + 104]
        mov r15, [rsp + 112]
        add rsp, 232
        iretq

    .global __mirage_syscall_entry
    .type __mirage_syscall_entry,@function
__mirage_syscall_entry:
        swapgs
        lfence
        mov gs:[8], rsp
        mov rsp, gs:[0]
        cld
        /* The native ABI reserves syscall number 0 for getpid.
           No user memory, FP state, live kernel object or Rust call is
           touched. Only RAX/RCX/R11 (the syscall ABI clobbers) are used. */
        test rax,rax
        jne .Lsyscall_slow
        cmp qword ptr gs:[72],0
        je .Lsyscall_slow
        cmp qword ptr gs:[16],0
        je .Lsyscall_slow
        cmp qword ptr gs:[64],1
        jbe .Lsyscall_slow
        /* Reject unusual flags and non-user-canonical RIP/RSP before SYSRET.
           AMD and Intel differ on fault privilege for unsafe return RIP. */
        test r11,0x77100
        jnz .Lsyscall_slow
        test r11,0x200
        jz .Lsyscall_slow
        mov rax,rcx
        shr rax,47
        jnz .Lgetpid_slow
        mov rax,gs:[8]
        shr rax,47
        jnz .Lgetpid_slow
        dec qword ptr gs:[72]
        lock inc qword ptr gs:[80]
        mov rax,gs:[64]
        mov rsp,gs:[8]
        swapgs
        sysretq
.Lgetpid_slow:
        xor eax,eax
.Lsyscall_slow:
        push 0x23
        push qword ptr gs:[8]
        push r11
        push 0x1b
        push rcx
        push 0x5cca11
        push 128
        jmp __mirage_interrupt_entry

    .global __mirage_context_save
    .type __mirage_context_save,@function
__mirage_context_save:
        mov [rdi + 0], rax
        mov [rdi + 8], rbx
        mov [rdi + 16], rcx
        mov [rdi + 24], rdx
        mov [rdi + 32], rsi
        mov [rdi + 40], rdi
        mov [rdi + 48], rbp
        mov [rdi + 56], r8
        mov [rdi + 64], r9
        mov [rdi + 72], r10
        mov [rdi + 80], r11
        mov [rdi + 88], r12
        mov [rdi + 96], r13
        mov [rdi + 104], r14
        mov [rdi + 112], r15
        lea rax, [rip + 1f]
        mov [rdi + 120], rax
        pushfq
        pop rax
        mov [rdi + 136], rax
        mov [rdi + 144], rsp
        mov rax, cs
        mov [rdi + 128], rax
        mov rax, ss
        mov [rdi + 152], rax
        mov rax, fs
        mov [rdi + 160], rax
        mov rax, gs
        mov [rdi + 168], rax
        xor rax, rax
        mov [rdi + 176], rax
        mov [rdi + 184], rax
        mov [rdi + 192], rax
        mov [rdi + 200], rax
        mov rax, [rdi + 128]
        and rax, 3
        mov [rdi + 208], rax
1:
        ret

    .global __mirage_context_restore
    .type __mirage_context_restore,@function
__mirage_context_restore:
        pushfq
        cli
        push rbx
        push rbp
        push r12
        push r13
        push r14
        push r15
        mov gs:[16], rsp

        mov r9, gs:[48]
        test r9, r9
        jz 6f
        cmp qword ptr [rip+__mirage_xstate_mask],0
        je .Ldispatch_fxsave
        mov eax,7
        xor edx,edx
        xsave64 [r9]
        jmp 6f
.Ldispatch_fxsave:
        fxsave64 [r9]
6:
        mov rax, [rdi + 176]
        mov rdx, rax
        shr rdx, 32
        mov ecx, 0xc0000100
        wrmsr

        mov rax, [rdi + 184]
        mov rdx, rax
        shr rdx, 32
        mov ecx, 0xc0000102
        wrmsr

        mov rax, [rdi + 208]
        and rax, 3
        cmp rax, 3
        jne 1f
        jmp 2f

1:
        mov rax, [rdi + 152]
        push rax
        mov rax, [rdi + 144]
        push rax
        mov rax, [rdi + 136]
        push rax
        mov rax, [rdi + 128]
        push rax
        mov rax, [rdi + 120]
        push rax
        /* Restore private FP context for an admitted ring-0 worker.
           Unlike ring-3 entry, GS remains the kernel per-CPU base. */
        cmp qword ptr gs:[56],1
        jne 4f
        mov r9,gs:[40]
        test r9,r9
        jz 4f
        cmp qword ptr [rip+__mirage_xstate_mask],0
        je .Lkernel_worker_fxrestore
        mov eax,7
        xor edx,edx
        xrstor64 [r9]
        jmp 4f
.Lkernel_worker_fxrestore:
        fxrstor64 [r9]
        jmp 4f

2:
        mov rax, [rdi + 152]
        push rax
        mov rax, [rdi + 144]
        push rax
        mov rax, [rdi + 136]
        push rax
        mov rax, [rdi + 128]
        push rax
        mov rax, [rdi + 120]
        push rax
        mov r9, gs:[40]
        test r9, r9
        jz 6f
        cmp qword ptr [rip+__mirage_xstate_mask],0
        je .Luser_fxrestore
        mov eax,7
        xor edx,edx
        xrstor64 [r9]
        jmp 6f
.Luser_fxrestore:
        fxrstor64 [r9]
6:
        swapgs
4:
        mov rbx, [rdi + 8]
        mov rcx, [rdi + 16]
        mov rdx, [rdi + 24]
        mov rsi, [rdi + 32]
        mov rbp, [rdi + 48]
        mov r8,  [rdi + 56]
        mov r9,  [rdi + 64]
        mov r10, [rdi + 72]
        mov r11, [rdi + 80]
        mov r12, [rdi + 88]
        mov r13, [rdi + 96]
        mov r14, [rdi + 104]
        mov r15, [rdi + 112]
        mov rax, [rdi + 0]
        mov rdi, [rdi + 40]
        iretq

    .global __mirage_return_to_user_mode
    .type __mirage_return_to_user_mode,@function
__mirage_return_to_user_mode:
        jmp __mirage_context_restore

    .global __mirage_return_to_kernel_mode
    .type __mirage_return_to_kernel_mode,@function
__mirage_return_to_kernel_mode:
        jmp __mirage_context_restore

    /* A LAPIC spurious interrupt has no ISR bit and must not receive EOI. */
    .global __mirage_isr_apic_spurious
    .type __mirage_isr_apic_spurious,@function
__mirage_isr_apic_spurious:
    iretq
