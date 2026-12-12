//! Synchronisation primitives tailored for Mirage's cooperative kernel model.

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::arch::x86_64;

/// A simple spin lock that can be used in the `no_std` environment.
///
/// The guard implements `Deref` and `DerefMut`, providing interior mutability
/// for the protected data structure. The lock is fair enough for the simulated
/// environment where all cores take short critical sections.
pub struct SpinLock<T> {
    flag: AtomicBool,
    data: UnsafeCell<T>,
}

unsafe impl<T: Send> Send for SpinLock<T> {}
unsafe impl<T: Send> Sync for SpinLock<T> {}

impl<T> SpinLock<T> {
    pub const fn new(value: T) -> Self {
        Self {
            flag: AtomicBool::new(false),
            data: UnsafeCell::new(value),
        }
    }

    /// Acquire the lock, spinning until it becomes available.
    pub fn lock(&self) -> SpinLockGuard<'_, T> {
        while self
            .flag
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            x86_64::cpu_relax();
        }
        SpinLockGuard { lock: self }
    }

    /// Attempt to take the lock without blocking.
    pub fn try_lock(&self) -> Option<SpinLockGuard<'_, T>> {
        if self
            .flag
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            Some(SpinLockGuard { lock: self })
        } else {
            None
        }
    }

    fn unlock(&self) {
        self.flag.store(false, Ordering::Release);
    }
}

pub struct SpinLockGuard<'a, T> {
    lock: &'a SpinLock<T>,
}

impl<'a, T> Deref for SpinLockGuard<'a, T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        unsafe { &*self.lock.data.get() }
    }
}

impl<'a, T> DerefMut for SpinLockGuard<'a, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<'a, T> Drop for SpinLockGuard<'a, T> {
    fn drop(&mut self) {
        self.lock.unlock();
    }
}


/// Fair IRQ-safe ticket lock for short, nonblocking metadata critical sections.
/// Interrupts are disabled before ticket acquisition and restored after release.
/// Do not use for disk I/O, waits, or callbacks that may sleep. The old SpinLock
/// remains for legacy scoped services until their lock order has been audited.
pub struct IrqTicketLock<T>{
    next:core::sync::atomic::AtomicUsize,
    serving:core::sync::atomic::AtomicUsize,
    data:UnsafeCell<T>,
}
unsafe impl<T:Send> Send for IrqTicketLock<T>{}
unsafe impl<T:Send> Sync for IrqTicketLock<T>{}
pub struct IrqTicketGuard<'a,T>{
    lock:&'a IrqTicketLock<T>,
    restore_if:bool,
    // Interrupt state belongs to this CPU; a guard cannot migrate.
    _local:core::marker::PhantomData<*mut ()>,
}
impl<T> IrqTicketLock<T>{
    pub const fn new(value:T)->Self{
        Self{next:core::sync::atomic::AtomicUsize::new(0),
             serving:core::sync::atomic::AtomicUsize::new(0),data:UnsafeCell::new(value)}
    }
    fn irq_save()->bool{
        #[cfg(all(target_os="none",not(test)))]
        {let enabled=x86_64::interrupts::are_enabled();x86_64::interrupts::disable();enabled}
        #[cfg(not(all(target_os="none",not(test))))]
        {false}
    }
    fn irq_restore(enabled:bool){
        #[cfg(all(target_os="none",not(test)))]
        if enabled{x86_64::interrupts::enable();}
        #[cfg(not(all(target_os="none",not(test))))]
        let _=enabled;
    }
    pub fn lock(&self)->IrqTicketGuard<'_,T>{
        let restore_if=Self::irq_save();
        let ticket=self.next.fetch_add(1,Ordering::Relaxed);
        while self.serving.load(Ordering::Acquire)!=ticket{core::hint::spin_loop();}
        IrqTicketGuard{lock:self,restore_if,_local:core::marker::PhantomData}
    }
    pub fn try_lock(&self)->Option<IrqTicketGuard<'_,T>>{
        let restore_if=Self::irq_save();
        let serving=self.serving.load(Ordering::Acquire);
        if self.next.compare_exchange(serving,serving.wrapping_add(1),Ordering::Acquire,Ordering::Relaxed).is_err(){
            Self::irq_restore(restore_if);return None;
        }
        Some(IrqTicketGuard{lock:self,restore_if,_local:core::marker::PhantomData})
    }
}
impl<T> Deref for IrqTicketGuard<'_,T>{
    type Target=T;
    fn deref(&self)->&T{unsafe{&*self.lock.data.get()}}
}
impl<T> DerefMut for IrqTicketGuard<'_,T>{
    fn deref_mut(&mut self)->&mut T{unsafe{&mut *self.lock.data.get()}}
}
impl<T> Drop for IrqTicketGuard<'_,T>{
    fn drop(&mut self){
        self.lock.serving.fetch_add(1,Ordering::Release);
        IrqTicketLock::<T>::irq_restore(self.restore_if);
    }
}

#[cfg(test)]
mod irq_ticket_tests{
    extern crate std;
    use super::*;
    #[test]
    fn ticket_lock_contended_updates(){
        use self::std::{sync::Arc,thread};
        let value=Arc::new(IrqTicketLock::new(0usize));
        let mut handles=std::vec::Vec::new();
        for _ in 0..8{
            let value=value.clone();
            handles.push(thread::spawn(move||{for _ in 0..1000{*value.lock()+=1;}}));
        }
        for h in handles{h.join().unwrap();}
        assert_eq!(*value.lock(),8000);
        let g=value.lock();
        assert!(value.try_lock().is_none());
        drop(g);
        assert!(value.try_lock().is_some());
    }
}
