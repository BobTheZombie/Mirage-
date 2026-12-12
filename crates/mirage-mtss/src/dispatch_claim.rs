//! Exact dispatch ownership with independently claimable CPU slots.
//! Equal thread IDs are serialized by a short hashed metadata lock; unrelated
//! threads can claim different executors concurrently. Hash collisions only
//! serialize metadata, never reject an otherwise valid distinct thread.
use core::sync::atomic::{AtomicBool,AtomicU64,AtomicUsize,Ordering};

const SHARDS:usize=32;
pub struct DispatchClaims<const CPUS:usize,const SLOTS:usize>{
    shards:[AtomicBool;SHARDS],
    cpus:[AtomicU64;CPUS],
    active:AtomicUsize,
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
        Self{shards:[const{AtomicBool::new(false)};SHARDS],
             cpus:[const{AtomicU64::new(0)};CPUS],active:AtomicUsize::new(0)}
    }
    fn metadata(&self,id:u64)->MetadataGuard<'_>{
        let hash=id^(id>>17)^(id>>32);
        let lock=&self.shards[(hash as usize)%SHARDS];
        while lock.compare_exchange_weak(false,true,Ordering::Acquire,Ordering::Relaxed).is_err(){
            core::hint::spin_loop();
        }
        MetadataGuard(lock)
    }
    pub fn try_claim(&self,cpu:usize,id:u64)->Option<DispatchClaim<'_,CPUS,SLOTS>>{
        if id==0||cpu>=CPUS||SLOTS==0{return None;}
        let _guard=self.metadata(id);
        if self.cpus[cpu].load(Ordering::Acquire)!=0{return None;}
        // The ID's shard excludes a concurrent claim or release of the
        // same thread. Other CPUs may change unrelated IDs during the scan.
        if self.cpus.iter().any(|slot|slot.load(Ordering::Acquire)==id){return None;}
        // In the normal hardware configuration SLOTS >= CPUS. The CPU
        // slots enforce capacity themselves, with no global counter RMW.
        if SLOTS<CPUS && self.active.fetch_update(Ordering::AcqRel,Ordering::Relaxed,
            |n|if n<SLOTS{Some(n+1)}else{None}).is_err(){return None;}
        if self.cpus[cpu].compare_exchange(0,id,Ordering::AcqRel,Ordering::Acquire).is_err(){
            if SLOTS<CPUS{self.active.fetch_sub(1,Ordering::AcqRel);}
            return None;
        }
        Some(DispatchClaim{table:self,cpu,id})
    }
    pub fn owner(&self,cpu:usize)->Option<u64>{
        let id=self.cpus.get(cpu)?.load(Ordering::Acquire);
        if id==0{None}else{Some(id)}
    }
}
impl<const CPUS:usize,const SLOTS:usize> Drop for DispatchClaim<'_,CPUS,SLOTS>{
    fn drop(&mut self){
        let _guard=self.table.metadata(self.id);
        assert_eq!(self.table.cpus[self.cpu].swap(0,Ordering::AcqRel),self.id);
        if SLOTS<CPUS{self.table.active.fetch_sub(1,Ordering::AcqRel);}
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
    #[test] fn distinct_threads_racing_one_cpu_have_one_owner(){
        let claims=Arc::new(DispatchClaims::<2,4>::new());
        let begin=Arc::new(Barrier::new(8));
        let end=Arc::new(Barrier::new(8));
        let winners=Arc::new(AtomicUsize::new(0));
        let mut workers=std::vec::Vec::new();
        for id in 1..=8{
            let (c,b,e,w)=(claims.clone(),begin.clone(),end.clone(),winners.clone());
            workers.push(thread::spawn(move||{
                b.wait();let claim=c.try_claim(0,id);
                if claim.is_some(){w.fetch_add(1,Ordering::SeqCst);}
                e.wait();drop(claim);
            }));
        }
        for w in workers{w.join().unwrap();}
        assert_eq!(winners.load(Ordering::SeqCst),1);
        assert_eq!(claims.owner(0),None);
        assert!(claims.try_claim(0,99).is_some());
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
