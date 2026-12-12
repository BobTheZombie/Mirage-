//! Fixed-capacity futex wait queues keyed by user address and address space.

use crate::kernel::thread::ThreadId;

pub const MAX_FUTEX_WAITERS: usize = crate::kernel::thread::MAX_THREADS;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FutexKey {
    pub owner: u64,
    pub address: u64,
}

impl FutexKey {
    pub const fn new(owner: u64, address: u64) -> Self {
        Self { owner, address }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FutexWaiter {
    pub key: FutexKey,
    pub thread: ThreadId,
    pub deadline_ns: Option<u128>,
}

impl FutexWaiter {
    pub const fn new(key: FutexKey, thread: ThreadId, deadline_ns: Option<u128>) -> Self {
        Self {
            key,
            thread,
            deadline_ns,
        }
    }
}

#[derive(Clone, Copy)]
pub struct FutexTable<const MAX: usize> {
    waiters: [Option<FutexWaiter>; MAX],
    deadlines:crate::kernel::timer::DeadlineQueue<MAX>,
}

impl<const MAX: usize> FutexTable<MAX> {
    pub const fn new() -> Self {
        Self {
            waiters: [None; MAX],
            deadlines:crate::kernel::timer::DeadlineQueue::new(),
        }
    }

    pub fn reset(&mut self) {
        let mut idx = 0usize;
        while idx < MAX {
            self.waiters[idx] = None;
            idx += 1;
        }
        self.deadlines=crate::kernel::timer::DeadlineQueue::new();
    }

    pub(crate) fn diagnostic_deadlines(&self)->(usize,Option<u128>){(self.deadlines.len(),self.deadlines.next())}

    pub fn enqueue(
        &mut self,
        key: FutexKey,
        thread: ThreadId,
        deadline_ns: Option<u128>,
    ) -> Result<(), FutexTableError> {
        let mut idx = 0usize;
        let mut free = None;
        while idx < MAX {
            match self.waiters[idx] {
                Some(waiter) if waiter.thread == thread => {
                    self.waiters[idx] = Some(FutexWaiter::new(key, thread, deadline_ns));
                    self.deadlines.set(idx,deadline_ns);
                    return Ok(());
                }
                None if free.is_none() => free = Some(idx),
                _ => {}
            }
            idx += 1;
        }

        let slot = free.ok_or(FutexTableError::Full)?;
        self.waiters[slot] = Some(FutexWaiter::new(key, thread, deadline_ns));
        self.deadlines.set(slot,deadline_ns);
        Ok(())
    }

    pub fn wake(&mut self, key: FutexKey, limit: usize, out: &mut [Option<ThreadId>]) -> usize {
        if limit == 0 || out.is_empty() {
            return 0;
        }
        let mut count = 0usize;
        let mut idx = 0usize;
        while idx < MAX && count < limit && count < out.len() {
            if let Some(waiter) = self.waiters[idx] {
                if waiter.key == key {
                    self.waiters[idx] = None;
                    self.deadlines.remove(idx);
                    out[count] = Some(waiter.thread);
                    count += 1;
                }
            }
            idx += 1;
        }
        count
    }

    pub fn expire(&mut self, now_ns: u128, out: &mut [Option<ThreadId>]) -> usize {
        let mut count=0;
        while count<out.len(){
            let Some(idx)=self.deadlines.pop_due(now_ns) else{break;};
            if let Some(waiter)=self.waiters[idx].take(){
                out[count]=Some(waiter.thread);count+=1;
            }
        }
        count
    }

    pub fn remove_thread(&mut self, thread: ThreadId) {
        let mut idx = 0usize;
        while idx < MAX {
            if let Some(waiter) = self.waiters[idx] {
                if waiter.thread == thread {
                    self.waiters[idx] = None; self.deadlines.remove(idx);
                }
            }
            idx += 1;
        }
    }

    pub fn remove_owner(&mut self, owner: u64) {
        let mut idx = 0usize;
        while idx < MAX {
            if let Some(waiter) = self.waiters[idx] {
                if waiter.key.owner == owner {
                    self.waiters[idx] = None; self.deadlines.remove(idx);
                }
            }
            idx += 1;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FutexTableError {
    Full,
}


#[cfg(test)]
mod deadline_tests{
    use super::*;
    #[test]
    fn timed_futex_wake_cancel_and_reuse(){
        let mut f=FutexTable::<4>::new();
        let key=FutexKey::new(1,16);
        let a=ThreadId::new(1);let b=ThreadId::new(2);
        f.enqueue(key,a,Some(20)).unwrap();f.enqueue(key,b,Some(10)).unwrap();
        let mut out=[None;4];
        assert_eq!(f.expire(9,&mut out),0);
        assert_eq!(f.expire(10,&mut out),1);assert_eq!(out[0],Some(b));
        assert_eq!(f.wake(key,1,&mut out),1);assert_eq!(out[0],Some(a));
        f.enqueue(key,b,Some(30)).unwrap();f.remove_owner(1);
        assert_eq!(f.expire(100,&mut out),0);
        f.enqueue(key,a,None).unwrap();assert_eq!(f.expire(u128::MAX,&mut out),0);
    }
}
