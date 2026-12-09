//! Portable atomic admission guard: one execution per CPU and thread ID.
//! This is not a run queue; the scheduler must still own selection and
//! publish the address space before entering user mode.
use core::sync::atomic::{AtomicU64,Ordering};

pub struct DispatchClaims<const CPUS:usize,const SLOTS:usize>{
    cpus:[AtomicU64;CPUS],
    threads:[AtomicU64;SLOTS],
}
pub struct DispatchClaim<'a,const CPUS:usize,const SLOTS:usize>{
    table:&'a DispatchClaims<CPUS,SLOTS>,cpu:usize,slot:usize,id:u64,
}
impl<const CPUS:usize,const SLOTS:usize> DispatchClaims<CPUS,SLOTS>{
    pub const fn new()->Self{Self{cpus:[const{AtomicU64::new(0)};CPUS],threads:[const{AtomicU64::new(0)};SLOTS]}}
    pub fn try_claim(&self,cpu:usize,id:u64)->Option<DispatchClaim<'_,CPUS,SLOTS>>{
        if id==0||cpu>=CPUS||SLOTS==0{return None;}
        // Hash collisions fail closed. Never admit two CPUs for the same ID.
        let slot=(id%(SLOTS as u64)) as usize;
        self.cpus[cpu].compare_exchange(0,id,Ordering::AcqRel,Ordering::Acquire).ok()?;
        if self.threads[slot].compare_exchange(0,id,Ordering::AcqRel,Ordering::Acquire).is_err(){
            self.cpus[cpu].store(0,Ordering::Release);return None;
        }
        Some(DispatchClaim{table:self,cpu,slot,id})
    }
    pub fn owner(&self,cpu:usize)->Option<u64>{let id=self.cpus.get(cpu)?.load(Ordering::Acquire);if id==0{None}else{Some(id)}}
}
impl<const CPUS:usize,const SLOTS:usize> Drop for DispatchClaim<'_,CPUS,SLOTS>{
    fn drop(&mut self){
        debug_assert_eq!(self.table.threads[self.slot].load(Ordering::Relaxed),self.id);
        self.table.threads[self.slot].store(0,Ordering::Release);
        self.table.cpus[self.cpu].store(0,Ordering::Release);
    }
}
#[cfg(test)]
mod tests{
    extern crate std;
    use super::*;
    use self::std::{sync::{Arc,Barrier,atomic::{AtomicUsize,Ordering}},thread};
    #[test] fn same_thread_cannot_dispatch_concurrently(){
        let claims=Arc::new(DispatchClaims::<8,64>::new());
        let start=Arc::new(Barrier::new(8));let finish=Arc::new(Barrier::new(8));
        let won=Arc::new(AtomicUsize::new(0));let mut workers=std::vec::Vec::new();
        for cpu in 0..8{let (claims,start,finish,won)=(claims.clone(),start.clone(),finish.clone(),won.clone());
            workers.push(thread::spawn(move||{start.wait();let claim=claims.try_claim(cpu,17);
                if claim.is_some(){won.fetch_add(1,Ordering::SeqCst);}
                finish.wait();drop(claim);}));
        }
        for w in workers{w.join().unwrap();}
        assert_eq!(won.load(Ordering::SeqCst),1);assert!(claims.try_claim(0,17).is_some());
    }
    #[test] fn core_and_collision_ownership_rollback(){
        let t=DispatchClaims::<2,4>::new();let a=t.try_claim(0,1).unwrap();
        assert_eq!(t.owner(0),Some(1));assert!(t.try_claim(0,2).is_none());
        assert!(t.try_claim(1,5).is_none());assert_eq!(t.owner(1),None);
        let b=t.try_claim(1,2).unwrap();drop(a);drop(b);
        assert!(t.try_claim(1,5).is_some());
    }
}
