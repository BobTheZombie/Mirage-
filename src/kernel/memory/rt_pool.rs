//! Nonblocking precommitted page pool for latency-sensitive kernel clients.
//! No page-table changes, global heap lock, or unbounded retry on acquisition.
//! Exhaustion/contention is reported to the caller, never hidden by a fallback.
use core::{ptr::NonNull,sync::atomic::{AtomicU64,AtomicUsize,Ordering}};
use super::PAGE_SIZE;

pub const PAGE_COUNT:usize=64;
const MAX_ATTEMPTS:usize=4;
static BASE:AtomicUsize=AtomicUsize::new(0);
static AVAILABLE:AtomicU64=AtomicU64::new(0);
static MISSES:AtomicU64=AtomicU64::new(0);

/// BSP-only boot initialization, before SMP workers and user tasks start.
#[cfg(all(not(test),not(feature="qfs-std"),target_os="none"))]
pub(super) fn initialize()->bool{
    if BASE.load(Ordering::Acquire)!=0{return true;}
    let Some(p)=super::malloc_aligned(PAGE_COUNT*PAGE_SIZE,PAGE_SIZE)else{return false;};
    // Pool ownership persists for the lifetime of the kernel.
    unsafe{core::ptr::write_bytes(p.as_ptr(),0,PAGE_COUNT*PAGE_SIZE);}
    BASE.store(p.as_ptr() as usize,Ordering::Release);
    AVAILABLE.store(u64::MAX,Ordering::Release);
    true
}

fn claim(bits:&AtomicU64)->Option<usize>{
    for _ in 0..MAX_ATTEMPTS{
        let old=bits.load(Ordering::Acquire);
        if old==0{return None;}
        let index=old.trailing_zeros() as usize;
        if bits.compare_exchange_weak(old,old&!(1u64<<index),Ordering::AcqRel,Ordering::Relaxed).is_ok(){
            return Some(index);
        }
    }
    None
}

/// An exclusive, zeroed page. Dropping returns it to the reserve.
/// Callers must not retain raw pointers beyond the lifetime of the lease.
pub struct RtPage{
    index:usize,
    ptr:NonNull<u8>,
}
impl RtPage{
    pub fn as_mut_slice(&mut self)->&mut [u8]{
        // SAFETY: this lease owns exactly one claimed page until Drop.
        unsafe{core::slice::from_raw_parts_mut(self.ptr.as_ptr(),PAGE_SIZE)}
    }
}
impl Drop for RtPage{
    fn drop(&mut self){
        // Publish the page only after all accesses by the prior owner.
        AVAILABLE.fetch_or(1u64<<self.index,Ordering::Release);
    }
}

pub fn try_alloc_page()->Option<RtPage>{
    let base=BASE.load(Ordering::Acquire);
    if base==0{return None;}
    let Some(index)=claim(&AVAILABLE)else{
        MISSES.fetch_add(1,Ordering::Relaxed);
        return None;
    };
    let ptr=unsafe{NonNull::new_unchecked((base+index*PAGE_SIZE) as *mut u8)};
    unsafe{core::ptr::write_bytes(ptr.as_ptr(),0,PAGE_SIZE);}
    Some(RtPage{index,ptr})
}

/// Total reserve, currently free pages, failed acquisitions.
pub fn stats()->(usize,usize,u64){
    let total=if BASE.load(Ordering::Acquire)==0{0}else{PAGE_COUNT};
    (total,AVAILABLE.load(Ordering::Acquire).count_ones() as usize,MISSES.load(Ordering::Relaxed))
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn rt_pool_claim_is_bounded_and_reusable(){
        let bits=AtomicU64::new(u64::MAX);
        for index in 0..64{assert_eq!(claim(&bits),Some(index));}
        assert_eq!(claim(&bits),None);
        bits.fetch_or(1<<37,Ordering::Release);
        assert_eq!(claim(&bits),Some(37));
        assert_eq!(claim(&bits),None);
    }
}
