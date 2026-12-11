//! Exact atomic admission guard: one execution per CPU and thread ID.
//! The short metadata lock covers only claim/release, never user execution.
//! Thread IDs are monotonically allocated, not bounded table indices.
use core::sync::atomic::{AtomicBool,AtomicU64,Ordering};

pub struct DispatchClaims<const CPUS:usize,const SLOTS:usize>{
    lock:AtomicBool,
    cpus:[AtomicU64;CPUS],
}
struct MetadataGuard<'a>(&'a AtomicBool);
impl Drop for MetadataGuard<'_>{
    fn drop(&mut self){self.0.store(false,Ordering::Release);}
}
pub struct DispatchClaim<'a,const CPUS:usize,const SLOTS:usize>{
    table:&'a DispatchClaims<CPUS,SLOTS>,cpu:usize,id:u64,
}
impl<const CPUS:usize,const SLOTS:usize> DispatchClaims<CPUS,SLOTS>{
    pub const fn new()->Self{
        Self{lock:AtomicBool::new(false),cpus:[const{AtomicU64::new(0)};CPUS]}
    }
    fn metadata(&self)->MetadataGuard<'_>{
        while self.lock.compare_exchange_weak(false,true,Ordering::Acquire,Ordering::Relaxed).is_err(){
            core::hint::spin_loop();
        }
        MetadataGuard(&self.lock)
    }
    pub fn try_claim(&self,cpu:usize,id:u64)->Option<DispatchClaim<'_,CPUS,SLOTS>>{
        if id==0||cpu>=CPUS||SLOTS==0{return None;}
        let _guard=self.metadata();
        if self.cpus[cpu].load(Ordering::Relaxed)!=0{return None;}
        let mut active=0;
        for slot in &self.cpus{
            let owner=slot.load(Ordering::Relaxed);
            if owner==id{return None;}
            if owner!=0{active+=1;}
        }
        if active>=SLOTS{return None;}
        self.cpus[cpu].store(id,Ordering::Release);
        Some(DispatchClaim{table:self,cpu,id})
    }
    pub fn owner(&self,cpu:usize)->Option<u64>{
        let id=self.cpus.get(cpu)?.load(Ordering::Acquire);
        if id==0{None}else{Some(id)}
    }
}
impl<const CPUS:usize,const SLOTS:usize> Drop for DispatchClaim<'_,CPUS,SLOTS>{
    fn drop(&mut self){
        let _guard=self.table.metadata();
        debug_assert_eq!(self.table.cpus[self.cpu].load(Ordering::Relaxed),self.id);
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
    #[test] fn core_ownership_and_distinct_colliding_ids(){
        let t=DispatchClaims::<2,4>::new();let a=t.try_claim(0,1).unwrap();
        assert_eq!(t.owner(0),Some(1));
        assert!(t.try_claim(0,2).is_none());
        assert!(t.try_claim(1,1).is_none());
        assert_eq!(t.owner(1),None);
        let b=t.try_claim(1,5).unwrap();
        assert_eq!(t.owner(1),Some(5));
        drop(a);drop(b);
        assert!(t.try_claim(0,5).is_some());
    }
    #[test] fn six_concurrent_ids_across_old_hash_wrap(){
        let claims=Arc::new(DispatchClaims::<6,256>::new());
        let start=Arc::new(Barrier::new(6));let finish=Arc::new(Barrier::new(6));
        let won=Arc::new(AtomicUsize::new(0));let mut workers=std::vec::Vec::new();
        for cpu in 0..6{
            let (claims,start,finish,won)=(claims.clone(),start.clone(),finish.clone(),won.clone());
            workers.push(thread::spawn(move||{
                start.wait();
                let id=10+cpu as u64*256;
                let claim=claims.try_claim(cpu,id);
                if claim.is_some(){won.fetch_add(1,Ordering::SeqCst);}
                finish.wait();
                drop(claim);
            }));
        }
        for w in workers{w.join().unwrap();}
        assert_eq!(won.load(Ordering::SeqCst),6);
        for cpu in 0..6{assert_eq!(claims.owner(cpu),None);}
    }
    #[test] fn capacity_and_invalid_ids(){
        let t=DispatchClaims::<2,1>::new();
        assert!(t.try_claim(0,0).is_none());
        assert!(t.try_claim(2,1).is_none());
        let a=t.try_claim(0,10).unwrap();
        assert!(t.try_claim(1,266).is_none());
        drop(a);
        assert!(t.try_claim(1,266).is_some());
    }
}
