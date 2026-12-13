/* The kernel addresses PerCpuState through GS. Tests use a private copy in
   RDI and the flat DS segment, running the same checks without SWAPGS or
   SYSRET. A slow exit must preserve RAX (including the upper 32 bits), RCX,
   R11 and every argument, and must not consume the shared slice budget. */
    .pushsection .rodata
    .p2align 3
.Lsysret_user_end:
    .quad 0x0000800000000000
    .popsection

    .macro TRY_SYSRET seg, base, slow
        cmp qword ptr \seg:[\base + {budget}], 0
        je \slow
        cmp qword ptr \seg:[\base + {scheduler_rsp}], 0
        je \slow
        cmp qword ptr \seg:[\base + {pid}], 1
        jbe \slow
        cmp qword ptr \seg:[\base + {tid}], 0
        je \slow
        cmp qword ptr \seg:[\base + {cpu}], {max_cpus}
        jae \slow

        /* Reject TF/IOPL/NT/RF/VM/AC, require IF and check bits 63:47 of
           both user addresses before changing RAX. Never load a user stack
           or touch a user pointer on this path. */
        test r11, 0x77100
        jnz \slow
        test r11, 0x200
        jz \slow
        cmp rcx, qword ptr [rip + .Lsysret_user_end]
        jae \slow
        test dword ptr \seg:[\base + {user_rsp} + 4], 0xffff8000
        jnz \slow

        cmp rax, {getpid}
        je .Lfast_getpid\@
        cmp rax, {gettid}
        je .Lfast_gettid\@
        cmp rax, {getcpu}
        jne \slow
        mov rax, \seg:[\base + {cpu}]
        lock inc qword ptr \seg:[\base + {cpu_count}]
        jmp .Lfast_done\@
.Lfast_gettid\@:
        mov rax, \seg:[\base + {tid}]
        lock inc qword ptr \seg:[\base + {tid_count}]
        jmp .Lfast_done\@
.Lfast_getpid\@:
        mov rax, \seg:[\base + {pid}]
        lock inc qword ptr \seg:[\base + {pid_count}]
.Lfast_done\@:
        dec qword ptr \seg:[\base + {budget}]
    .endm
