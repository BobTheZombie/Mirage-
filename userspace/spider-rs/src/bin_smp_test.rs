#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]

#[cfg(target_os = "none")]
use spider_rs::syscall;
#[cfg(target_os = "none")]
use core::fmt::{self, Write};

// Compose each diagnostic in one bounded buffer, so six workers cannot
// interleave pieces of a line across write syscalls.
#[cfg(target_os = "none")]
fn report(args:fmt::Arguments<'_>){
    struct Line {bytes:[u8;256],len:usize}
    impl Write for Line {
        fn write_str(&mut self,s:&str)->fmt::Result{
            let end=self.len.checked_add(s.len()).ok_or(fmt::Error)?;
            if end>self.bytes.len(){return Err(fmt::Error);}
            self.bytes[self.len..end].copy_from_slice(s.as_bytes());self.len=end;Ok(())
        }
    }
    let mut line=Line{bytes:[0;256],len:0};
    if line.write_fmt(args).is_ok(){let _=syscall::write(1,&line.bytes[..line.len]);}
}

#[cfg(target_os = "none")]
core::arch::global_asm!(r#"
.section .text._start,"ax",@progbits
.global _start
.type _start,@function
_start:
    cld
    xor ebp,ebp
    mov rdi,[rsp]
    lea rsi,[rsp+8]
    and rsp,-16
    call __mirage_smp_test_start
    ud2
.size _start,.-_start
.global __mirage_shared_worker_entry
.type __mirage_shared_worker_entry,@function
__mirage_shared_worker_entry:
    cld
    xor ebp,ebp
    and rsp,-16
    call __mirage_shared_worker
    ud2
.size __mirage_shared_worker_entry,.-__mirage_shared_worker_entry
"#);

#[cfg(target_os = "none")]
fn worker()->! {
    let pid=syscall::getpid();
    if pid<=0 {report(format_args!("SMP-TEST getpid failed raw={:#x}\n",pid as u64));syscall::exit(10);}
    for round in 0..8u64 {
        let expected=0x5a5a_0000_0000_0000u64 ^ ((pid as u64)<<16) ^ round;
        let before:u64;
        let observed:u64;
        let ret:isize;
        // XMM15 must survive both involuntary local timer interrupts
        // and explicit yields/migration. The syscall is inside the asm
        // block so no compiler-generated caller may clobber the sentinel.
        unsafe {core::arch::asm!(
            "movq xmm15, r8",
            "2:",
            "dec rcx",
            "jnz 2b",
            "movq r9, xmm15",
            "syscall",
            "movq rdx, xmm15",
            inlateout("rax") mirage_abi::syscall::SYS_YIELD as isize=>ret,
            in("r8") expected,
            inlateout("rcx") 20_000_000u64=>_,
            lateout("r9") before,lateout("r11") _,lateout("rdx") observed,
            lateout("xmm15") _,
            options(nostack),
        );}
        if before!=expected {report(format_args!("SMP-TEST pid={} round={} XMM15 before yield expected={:#018x} actual={:#018x}\n",pid,round,expected,before));syscall::exit(11);}
        if ret!=0 {report(format_args!("SMP-TEST pid={} round={} yield returned {:#x}\n",pid,round,ret as u64));syscall::exit(12);}
        if observed!=expected {report(format_args!("SMP-TEST pid={} round={} XMM15 after yield expected={:#018x} actual={:#018x}\n",pid,round,expected,observed));syscall::exit(13);}
    }
    if avx_available(){
        for round in 0..8u64 {
            let expected=0xa55a_ffff_0000_0000u64^((pid as u64)<<16)^round;
            let before:u64;let after:u64;let ret:isize;
            unsafe{core::arch::asm!(
                "vmovq xmm14,r8",
                "vpxor xmm15,xmm15,xmm15",
                "vinsertf128 ymm15,ymm15,xmm14,1",
                "2:","dec rcx","jnz 2b",
                "vextractf128 xmm14,ymm15,1","vmovq r9,xmm14",
                "syscall",
                "vextractf128 xmm14,ymm15,1","vmovq rdx,xmm14",
                "vzeroupper",
                inlateout("rax") mirage_abi::syscall::SYS_YIELD as isize=>ret,
                in("r8") expected,inlateout("rcx") 20_000_000u64=>_,
                lateout("r9") before,lateout("rdx") after,lateout("r11") _,
                lateout("xmm14") _,lateout("xmm15") _,options(nostack)
            );}
            if before!=expected || after!=expected || ret!=0{
                report(format_args!("SMP-AVX pid={} round={} expected={:#x} before={:#x} after={:#x} ret={:#x}\n",pid,round,expected,before,after,ret as u64));
                syscall::exit(14);
            }
        }
        report(format_args!("SMP-AVX pid={} YMM15 PASS\n",pid));
    }else{
        report(format_args!("SMP-AVX pid={} SKIP (OS AVX unavailable)\n",pid));
    }
    syscall::exit(0)
}

#[cfg(target_os="none")]
fn avx_available()->bool{
    let f=unsafe{core::arch::x86_64::__cpuid(1)}.ecx;
    if f&((1<<27)|(1<<28))!=((1<<27)|(1<<28)){return false;}
    let lo:u32;let hi:u32;
    unsafe{core::arch::asm!("xgetbv",in("ecx") 0u32,out("eax") lo,out("edx") hi,options(nostack,nomem));}
    let _=hi;lo&7==7
}

#[cfg(target_os="none")]
use core::sync::atomic::{AtomicU64,Ordering};
#[cfg(target_os="none")]
const SHARED_ITERATIONS:u64=200_000;
#[cfg(target_os="none")]
static SHARED_COUNT:AtomicU64=AtomicU64::new(0);
#[cfg(target_os="none")]
static SHARED_DONE:AtomicU64=AtomicU64::new(0);
#[cfg(target_os="none")]
static SHARED_GO:core::sync::atomic::AtomicBool=core::sync::atomic::AtomicBool::new(false);
#[cfg(target_os="none")]
#[repr(align(16))]
struct SharedStack([u8;16384]);
#[cfg(target_os="none")]
static mut SHARED_STACKS:[SharedStack;6]=[const{SharedStack([0;16384])};6];

#[cfg(target_os="none")]
#[no_mangle]
extern "C" fn __mirage_shared_worker()->!{
    while !SHARED_GO.load(Ordering::Acquire){syscall::yield_now();}
    for _ in 0..SHARED_ITERATIONS{SHARED_COUNT.fetch_add(1,Ordering::Relaxed);}
    SHARED_DONE.fetch_add(1,Ordering::Release);
    // Existing SYS_EXIT exits the entire process. Parent performs group exit.
    loop{syscall::yield_now();}
}

#[cfg(target_os="none")]
fn shared_test()->!{
    extern "C"{fn __mirage_shared_worker_entry();}
    let _=syscall::write(1,b"SMP-SHARED starting six threads on one CR3\n");
    for n in 0..6 {
        let top=unsafe{core::ptr::addr_of_mut!(SHARED_STACKS[n].0).cast::<u8>().add(16384)} as usize;
        let tid:isize;
        unsafe{core::arch::asm!("syscall",
            inlateout("rax") mirage_abi::syscall::MIRAGE_SYSCALL_CLONE as isize=>tid,
            in("rdi") __mirage_shared_worker_entry as usize,
            in("rsi") 2usize,in("rdx") 0x10900usize, // VM | SIGHAND | THREAD
            in("r10") 0usize,in("r8") top,in("r9") 0usize,
            lateout("rcx") _,lateout("r11") _,options(nostack));}
        if tid<=0{report(format_args!("SMP-SHARED clone={} failed raw={:#x}\n",n+1,tid as u64));syscall::exit(20);}
    }
    SHARED_GO.store(true,Ordering::Release);
    for _ in 0..100_000 {
        if SHARED_DONE.load(Ordering::Acquire)==6 {
            let count=SHARED_COUNT.load(Ordering::Acquire);
            report(format_args!("SMP-SHARED {} (threads=6 count={} expected={})\n",if count==6*SHARED_ITERATIONS{"PASS"}else{"FAIL"},count,6*SHARED_ITERATIONS));
            syscall::exit(if count==6*SHARED_ITERATIONS{0}else{21});
        }
        syscall::yield_now();
    }
    report(format_args!("SMP-SHARED FAIL timeout done={} count={}\n",SHARED_DONE.load(Ordering::Acquire),SHARED_COUNT.load(Ordering::Acquire)));
    syscall::exit(22);
}

#[cfg(target_os = "none")]
#[no_mangle]
pub extern "C" fn __mirage_smp_test_start(argc:usize,argv:*const *const u8)->! {
    if argc>1 {
        // The shell supplies valid argv pointers; only the two built-in modes
        // are accepted. Workers are spawned with argv[1]="worker".
        let mode=unsafe{**argv.add(1)};
        if mode==b's'{shared_test();}
        worker();
    }
    let path="/usr/bin/smp-test";
    let _=syscall::write(1,b"SMP-TEST starting six independent ring3 workers\n");
    let mut children=[0isize;6];
    let mut spawned=0;
    for child in &mut children {
        match syscall::spawn(path,&[path,"worker"],&[]){
            Ok(pid) if pid>0=>{*child=pid;spawned+=1;report(format_args!("SMP-TEST spawned worker={} pid={}\n",spawned,pid));}
            Ok(pid)=>{report(format_args!("SMP-TEST spawn worker={} invalid pid={}\n",spawned+1,pid));break;}
            Err(e)=>{report(format_args!("SMP-TEST spawn worker={} failed raw={:#018x}\n",spawned+1,e as u64));break;}
        }
    }
    let mut passed=0;
    for &pid in &children[..spawned] {
        match syscall::wait(pid){
            Ok(0)=>{passed+=1;report(format_args!("SMP-TEST pid={} PASS\n",pid));}
            Ok(status)=>{report(format_args!("SMP-TEST pid={} wait status={:#x} exit={} signal={}\n",pid,status,(status>>8)&255,status&127));}
            Err(e)=>{report(format_args!("SMP-TEST pid={} wait failed raw={:#018x}\n",pid,e as u64));}
        }
    }
    if passed==6 {
        let _=syscall::write(1,b"SMP-TEST PASS (6/6 workers)\n");
        syscall::exit(0)
    }
    report(format_args!("SMP-TEST FAIL (spawned={}/6 passed={}/6)\n",spawned,passed));
    syscall::exit(1)
}

#[cfg(target_os = "none")]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>)->! {syscall::exit(1)}

#[cfg(not(target_os = "none"))]
fn main(){eprintln!("smp-test: run inside GNU/Mirage");}
