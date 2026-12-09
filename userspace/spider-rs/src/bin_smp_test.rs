#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]

#[cfg(target_os = "none")]
use spider_rs::syscall;

#[cfg(target_os = "none")]
core::arch::global_asm!(r#"
.section .text._start,"ax",@progbits
.global _start
.type _start,@function
_start:
    cld
    xor ebp,ebp
    mov rdi,[rsp]
    and rsp,-16
    call __mirage_smp_test_start
    ud2
.size _start,.-_start
"#);

#[cfg(target_os = "none")]
fn worker()->! {
    let pid=syscall::getpid();
    if pid<=0 {syscall::exit(1);}
    for round in 0..8u64 {
        let expected=0x5a5a_0000_0000_0000u64 ^ ((pid as u64)<<16) ^ round;
        let observed:u64;
        // XMM15 must survive both involuntary local timer interrupts
        // and explicit yields/migration. The syscall is inside the asm
        // block so no compiler-generated caller may clobber the sentinel.
        unsafe {core::arch::asm!(
            "movq xmm15, r8",
            "2:",
            "dec rcx",
            "jnz 2b",
            "mov eax, {yield_nr}",
            "syscall",
            "movq rdx, xmm15",
            yield_nr=const mirage_abi::syscall::SYS_YIELD,
            in("r8") expected,
            inlateout("rcx") 20_000_000u64=>_,
            lateout("rax") _,lateout("r11") _,lateout("rdx") observed,
            lateout("xmm15") _,
            options(nostack),
        );}
        if observed!=expected {syscall::exit(1);}
    }
    syscall::exit(0)
}

#[cfg(target_os = "none")]
#[no_mangle]
pub extern "C" fn __mirage_smp_test_start(argc:usize)->! {
    if argc>1 {worker();}
    let path="/usr/bin/smp-test";
    let _=syscall::write(1,b"SMP-TEST starting six independent ring3 workers\n");
    let mut children=[0isize;6];
    let mut spawned=0;
    for child in &mut children {
        match syscall::spawn(path,&[path,"worker"],&[]){
            Ok(pid) if pid>0=>{*child=pid;spawned+=1;}
            _=>break,
        }
    }
    let mut passed=0;
    for &pid in &children[..spawned] {
        if syscall::wait(pid)==Ok(0){passed+=1;}
    }
    if passed==6 {
        let _=syscall::write(1,b"SMP-TEST PASS (6/6 workers)\n");
        syscall::exit(0)
    }
    let _=syscall::write(1,b"SMP-TEST FAIL (spawn, wait or XMM15 corruption)\n");
    syscall::exit(1)
}

#[cfg(target_os = "none")]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>)->! {syscall::exit(1)}

#[cfg(not(target_os = "none"))]
fn main(){eprintln!("smp-test: run inside GNU/Mirage");}
