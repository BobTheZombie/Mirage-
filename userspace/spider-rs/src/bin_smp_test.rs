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
    and rsp,-16
    call __mirage_smp_test_start
    ud2
.size _start,.-_start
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
