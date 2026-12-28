//! Native hardware entropy; no software PRNG or clock/PID fallback.
//! Instruction/feature definitions: AMD APM vol. 3 (24594), table 3-1.
use core::sync::atomic::{AtomicU64, Ordering};

pub(crate) const MAX_READ: usize = 4096;
const RETRIES: usize = 32;
static LAST_SEED: AtomicU64 = AtomicU64::new(0);
static LAST_RANDOM: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);
static ERRORS: AtomicU64 = AtomicU64::new(0);
static REJECTED: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error { Unavailable, Failed }

#[derive(Clone, Copy)]
pub(crate) struct Features { pub rdseed: bool, pub rdrand: bool }
pub(crate) fn features() -> Features {
    #[cfg(target_arch="x86_64")]
    {
        let max = core::arch::x86_64::__cpuid(0).eax;
        Features {
            rdrand: max >= 1 && core::arch::x86_64::__cpuid(1).ecx & (1<<30) != 0,
            rdseed: max >= 7 && core::arch::x86_64::__cpuid_count(7,0).ebx & (1<<18) != 0,
        }
    }
    #[cfg(not(target_arch="x86_64"))]
    { Features { rdseed:false, rdrand:false } }
}

fn retry(mut step: impl FnMut()->Option<u64>, last: &AtomicU64)->Option<u64> {
    for _ in 0..RETRIES {
        if let Some(word)=step() {
            // Fail closed on floating/stuck outputs (including the all-ones
            // failure signature seen on some AMD firmware) and consecutive
            // identical words. This is a sanity check, not a certification.
            if word != 0 && word != u64::MAX && last.swap(word,Ordering::Relaxed)!=word {
                return Some(word);
            }
            REJECTED.fetch_add(1,Ordering::Relaxed);
        }
        core::hint::spin_loop();
    }
    None
}

#[cfg(target_arch="x86_64")]
fn instruction(seed:bool)->Option<u64> {
    let word:u64;
    let ok:u8;
    // Call only when the current CPU advertises this instruction.
    unsafe {
        if seed {
            core::arch::asm!("rdseed {word}", "setc {ok}",
                word=out(reg)word,ok=out(reg_byte)ok, options(nomem,nostack));
        } else {
            core::arch::asm!("rdrand {word}", "setc {ok}",
                word=out(reg)word,ok=out(reg_byte)ok, options(nomem,nostack));
        }
    }
    (ok!=0).then_some(word)
}
#[cfg(not(target_arch="x86_64"))]
fn instruction(_seed:bool)->Option<u64>{None}

fn fill_with(out:&mut [u8], mut next:impl FnMut()->Option<u64>)->Result<usize,Error> {
    let limit=out.len().min(MAX_READ);
    let mut done=0;
    while done<limit {
        let Some(word)=next() else {
            ERRORS.fetch_add(1,Ordering::Relaxed);
            return if done==0 {Err(Error::Failed)}else{Ok(done)};
        };
        let n=(limit-done).min(8);
        out[done..done+n].copy_from_slice(&word.to_le_bytes()[..n]);
        done+=n;
        BYTES.fetch_add(n as u64,Ordering::Relaxed);
    }
    Ok(done)
}

pub(crate) fn read(out:&mut [u8])->Result<usize,Error> {
    if out.is_empty(){return Ok(0);}
    let f=features();
    if !f.rdseed && !f.rdrand {return Err(Error::Unavailable);}
    // Prefer the generator designed for bulk random numbers; fall back to
    // RDSEED when RDRAND is absent/exhausted. Every instruction is bounded.
    fill_with(out,|| {
        if f.rdrand {
            if let Some(v)=retry(||instruction(false),&LAST_RANDOM){return Some(v);}
        }
        if f.rdseed {retry(||instruction(true),&LAST_SEED)}else{None}
    })
}

pub(crate) fn diagnostics(out:&mut impl core::fmt::Write)->core::fmt::Result {
    let f=features();
    writeln!(out,"backend: {}",match (f.rdrand,f.rdseed) {
        (true,true)=>"rdrand+rdseed", (true,false)=>"rdrand", (false,true)=>"rdseed",
        _=>"unavailable",
    })?;
    writeln!(out,"rdrand: {}\nrdseed: {}\nmax_read: {}",f.rdrand,f.rdseed,MAX_READ)?;
    writeln!(out,"bytes_delivered: {}\nfailed_reads: {}\nrejected_words: {}",
        BYTES.load(Ordering::Relaxed),ERRORS.load(Ordering::Relaxed),REJECTED.load(Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rng_bounded_partial_and_zero_length() {
        let mut b=[0xaa;MAX_READ+1];
        assert_eq!(fill_with(&mut b,||Some(0x1020304050607080)),Ok(MAX_READ));
        assert_eq!(b[MAX_READ],0xaa);
        let mut n=0;
        b.fill(0xaa);
        assert_eq!(fill_with(&mut b,||{n+=1;(n==1).then_some(123)}),Ok(8));
        assert_eq!(b[8],0xaa);
        assert_eq!(fill_with(&mut b,||None),Err(Error::Failed));
        assert_eq!(fill_with(&mut [],||panic!()),Ok(0));
    }
    #[test]
    fn rng_health_rejects_repeated_and_constant_words() {
        let last=AtomicU64::new(0);
        let mut n=0;
        assert_eq!(retry(||{n+=1;Some(u64::MAX)},&last),None);
        assert_eq!(n,RETRIES);
        assert_eq!(retry(||Some(0),&last),None);
        assert_eq!(retry(||Some(123),&last),Some(123));
        assert_eq!(retry(||Some(123),&last),None);
        assert_eq!(retry(||Some(456),&last),Some(456));
    }
}
