//! Model-specific register helpers used during CPU bootstrap.

pub const IA32_EFER: u32 = 0xc000_0080;
pub const IA32_STAR: u32 = 0xc000_0081;
pub const IA32_LSTAR: u32 = 0xc000_0082;
pub const IA32_FMASK: u32 = 0xc000_0084;
pub const IA32_FS_BASE: u32 = 0xc000_0100;
pub const IA32_GS_BASE: u32 = 0xc000_0101;
pub const IA32_KERNEL_GS_BASE: u32 = 0xc000_0102;

const EFER_SYSCALL_ENABLE: u64 = 1;
const RFLAGS_INTERRUPT_ENABLE: u64 = 1 << 9;
const RFLAGS_DIRECTION: u64 = 1 << 10;

#[inline(always)]
pub unsafe fn read(msr: u32) -> u64 {
    let low: u32;
    let high: u32;
    core::arch::asm!(
        "rdmsr",
        in("ecx") msr,
        out("eax") low,
        out("edx") high,
        options(nomem, nostack, preserves_flags),
    );
    ((high as u64) << 32) | low as u64
}

#[inline(always)]
pub unsafe fn write(msr: u32, value: u64) {
    core::arch::asm!(
        "wrmsr",
        in("ecx") msr,
        in("eax") value as u32,
        in("edx") (value >> 32) as u32,
        options(nomem, nostack, preserves_flags),
    );
}

pub fn write_fs_base(base: u64) {
    #[cfg(not(test))]
    unsafe {
        write(IA32_FS_BASE, base);
    }

    #[cfg(test)]
    let _ = base;
}

pub fn write_gs_base(base: u64) {
    #[cfg(not(test))]
    unsafe {
        write(IA32_GS_BASE, base);
    }

    #[cfg(test)]
    let _ = base;
}

pub fn write_kernel_gs_base(base: u64) {
    #[cfg(not(test))]
    unsafe {
        write(IA32_KERNEL_GS_BASE, base);
    }

    #[cfg(test)]
    let _ = base;
}

/// Enable the `syscall` instruction and point it at the supplied kernel entry stub.
pub fn enable_syscall_entry(entry: usize, kernel_code_selector: u16, user_code_selector: u16) {
    #[cfg(not(test))]
    unsafe {
        let efer = read(IA32_EFER);
        write(IA32_EFER, efer | EFER_SYSCALL_ENABLE);

        let _=user_code_selector;
        let star = ((super::gdt::SYSRET_CODE_SELECTOR as u64 - 16) << 48) | ((kernel_code_selector as u64) << 32);
        write(IA32_STAR, star);
        write(IA32_LSTAR, entry as u64);
        // Mask IF, DF, TF, NT and AC on entry before touching kernel memory.
        write(IA32_FMASK, RFLAGS_INTERRUPT_ENABLE | RFLAGS_DIRECTION | (1<<8) | (1<<14) | (1<<18));
    }

    #[cfg(test)]
    let _ = (entry, kernel_code_selector, user_code_selector);
}

// Optional hardware probes only, after IDT installation. The assembly
// handles #GP(0) at the two guarded instruction addresses and nowhere else.
#[cfg(all(target_os="none",not(test),not(feature="emergency-boot")))]
extern "C" {
    fn __mirage_try_rdmsr(index:u32,value:*mut u64)->u32;
    fn __mirage_try_wrmsr(index:u32,value:u64)->u32;
}

#[cfg(all(target_os="none",not(test),not(feature="emergency-boot")))]
pub(super) unsafe fn try_read(index:u32)->Option<u64>{
    let mut value=0;
    (__mirage_try_rdmsr(index,&mut value)!=0).then_some(value)
}

#[cfg(all(target_os="none",not(test),not(feature="emergency-boot")))]
pub(super) unsafe fn try_write(index:u32,value:u64)->bool{
    __mirage_try_wrmsr(index,value)!=0
}
