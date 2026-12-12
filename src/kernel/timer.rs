//! Fixed-capacity sleep and process timer tracking for the kernel.

use crate::kernel::process::ProcessId;
use crate::kernel::thread::ThreadId;

pub const MAX_SLEEP_ENTRIES: usize = crate::kernel::thread::MAX_THREADS;
pub const MAX_PROCESS_TIMERS: usize = crate::kernel::MAX_PROCESSES * 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SleepEntry {
    pub process: ProcessId,
    pub thread: Option<ThreadId>,
    pub wake_deadline_ns: u128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExpiredSleep {
    pub process: ProcessId,
    pub thread: Option<ThreadId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessTimer {
    pub owner: ProcessId,
    pub id: u64,
    pub armed: bool,
    pub wake_deadline_ns: u128,
    pub interval_ns: u128,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExpiredTimer {
    pub owner: ProcessId,
    pub id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerError {
    Full,
    InvalidTimer,
}

/// Indexed, allocation-free deadline heap. A slot owns exactly one heap
/// entry. Removing/canceling a slot cannot leave a stale wakeup behind.
/// No-due checks O(1), arm/cancel/pop O(log N), deterministic tie order.
#[derive(Clone, Copy)]
pub(super) struct DeadlineQueue<const N:usize>{
    heap:[usize;N],
    positions:[usize;N],
    deadlines:[u128;N],
    len:usize,
}
impl<const N:usize> DeadlineQueue<N>{
    const NONE:usize=usize::MAX;
    pub(super) const fn new()->Self{
        Self{heap:[0;N],positions:[Self::NONE;N],deadlines:[0;N],len:0}
    }
    pub(super) fn len(&self)->usize{self.len}
    pub(super) fn next(&self)->Option<u128>{
        if self.len==0{None}else{Some(self.deadlines[self.heap[0]])}
    }
    fn less(&self,a:usize,b:usize)->bool{
        (self.deadlines[self.heap[a]],self.heap[a])<(self.deadlines[self.heap[b]],self.heap[b])
    }
    fn swap(&mut self,a:usize,b:usize){
        self.heap.swap(a,b);
        self.positions[self.heap[a]]=a;self.positions[self.heap[b]]=b;
    }
    fn up(&mut self,mut i:usize)->usize{
        while i>0{
            let parent=(i-1)/2;
            if !self.less(i,parent){break;}
            self.swap(i,parent);i=parent;
        }
        i
    }
    fn down(&mut self,mut i:usize){
        loop{
            let left=i*2+1;if left>=self.len{break;}
            let right=left+1;
            let child=if right<self.len&&self.less(right,left){right}else{left};
            if !self.less(child,i){break;}
            self.swap(child,i);i=child;
        }
    }
    pub(super) fn set(&mut self,slot:usize,deadline:Option<u128>){
        self.remove(slot);
        if let Some(d)=deadline{
            // Every valid slot can occur at most once, so insertion fits.
            debug_assert!(slot<N&&self.len<N);
            self.deadlines[slot]=d;
            let i=self.len;self.len+=1;
            self.heap[i]=slot;self.positions[slot]=i;
            self.up(i);
        }
    }
    pub(super) fn remove(&mut self,slot:usize){
        let i=self.positions[slot];
        if i==Self::NONE{return;}
        self.len-=1;
        self.positions[slot]=Self::NONE;
        if i<self.len{
            let last=self.heap[self.len];
            self.heap[i]=last;self.positions[last]=i;
            let j=self.up(i);self.down(j);
        }
    }
    pub(super) fn pop_due(&mut self,now:u128)->Option<usize>{
        if self.next()? > now{return None;}
        let slot=self.heap[0];self.remove(slot);Some(slot)
    }
}

#[derive(Clone, Copy)]
pub struct TimerManager<const SLEEP_CAP: usize, const TIMER_CAP: usize> {
    sleeps: [Option<SleepEntry>; SLEEP_CAP],
    timers: [Option<ProcessTimer>; TIMER_CAP],
    next_timer_id: u64,
    sleep_deadlines:DeadlineQueue<SLEEP_CAP>,
    timer_deadlines:DeadlineQueue<TIMER_CAP>,
}

impl<const SLEEP_CAP: usize, const TIMER_CAP: usize> TimerManager<SLEEP_CAP, TIMER_CAP> {
    pub const fn new() -> Self {
        Self {
            sleeps: [None; SLEEP_CAP],
            timers: [None; TIMER_CAP],
            next_timer_id: 1,
            sleep_deadlines:DeadlineQueue::new(),
            timer_deadlines:DeadlineQueue::new(),
        }
    }

    pub fn reset(&mut self) {
        let mut idx = 0usize;
        while idx < SLEEP_CAP {
            self.sleeps[idx] = None;
            idx += 1;
        }
        idx = 0;
        while idx < TIMER_CAP {
            self.timers[idx] = None;
            idx += 1;
        }
        self.next_timer_id = 1;
        self.sleep_deadlines=DeadlineQueue::new();
        self.timer_deadlines=DeadlineQueue::new();
    }

    pub(crate) fn diagnostic_deadlines(&self)->(usize,usize,Option<u128>){
        let next=match(self.sleep_deadlines.next(),self.timer_deadlines.next()){
            (Some(a),Some(b))=>Some(a.min(b)),(a,b)=>a.or(b),
        };
        (self.sleep_deadlines.len(),self.timer_deadlines.len(),next)
    }

    pub fn add_sleep(
        &mut self,
        process: ProcessId,
        thread: Option<ThreadId>,
        wake_deadline_ns: u128,
    ) -> Result<(), TimerError> {
        let mut idx = 0usize;
        while idx < SLEEP_CAP {
            if self.sleeps[idx].is_none() {
                self.sleeps[idx] = Some(SleepEntry {
                    process,
                    thread,
                    wake_deadline_ns,
                });
                self.sleep_deadlines.set(idx,Some(wake_deadline_ns));
                return Ok(());
            }
            idx += 1;
        }
        Err(TimerError::Full)
    }

    pub fn expire_sleep(&mut self, now_ns: u128) -> Option<ExpiredSleep> {
        let idx=self.sleep_deadlines.pop_due(now_ns)?;
        let entry=self.sleeps[idx].take()?;
        Some(ExpiredSleep{process:entry.process,thread:entry.thread})
    }

    pub fn create_timer(&mut self, owner: ProcessId) -> Result<u64, TimerError> {
        let mut idx = 0usize;
        while idx < TIMER_CAP {
            if self.timers[idx].is_none() {
                let id = self.allocate_timer_id(owner);
                self.timers[idx] = Some(ProcessTimer {
                    owner,
                    id,
                    armed: false,
                    wake_deadline_ns: 0,
                    interval_ns: 0,
                });
                return Ok(id);
            }
            idx += 1;
        }
        Err(TimerError::Full)
    }

    /// ID zero is reserved for the process-wide POSIX alarm, independent
    /// of timer_create IDs. Cancel returns the previous rounded-up delay.
    pub fn set_alarm(&mut self, owner: ProcessId, now: u128, seconds: u32) -> Result<u32,TimerError> {
        let old=self.locate_timer(owner,0).ok();
        let remaining=old.and_then(|i|self.timers[i]).filter(|t|t.armed)
            .map(|t|t.wake_deadline_ns.saturating_sub(now).div_ceil(1_000_000_000).min(u32::MAX as u128) as u32).unwrap_or(0);
        if seconds==0 {
            if let Some(i)=old{self.timers[i]=None;self.timer_deadlines.remove(i);}
        } else {
            let i=old.or_else(||self.timers.iter().position(Option::is_none)).ok_or(TimerError::Full)?;
            let deadline=now.saturating_add(seconds as u128*1_000_000_000);
            self.timers[i]=Some(ProcessTimer{owner,id:0,armed:true,wake_deadline_ns:deadline,interval_ns:0});
            self.timer_deadlines.set(i,Some(deadline));
        }
        Ok(remaining)
    }

    pub fn timer(&self, owner: ProcessId, id: u64) -> Result<ProcessTimer, TimerError> {
        let idx = self.locate_timer(owner, id)?;
        self.timers[idx].ok_or(TimerError::InvalidTimer)
    }

    pub fn set_timer(
        &mut self,
        owner: ProcessId,
        id: u64,
        deadline_ns: Option<u128>,
        interval_ns: u128,
    ) -> Result<ProcessTimer, TimerError> {
        let idx = self.locate_timer(owner, id)?;
        let timer = self.timers[idx].as_mut().ok_or(TimerError::InvalidTimer)?;
        let previous = *timer;
        timer.interval_ns = interval_ns;
        if let Some(deadline) = deadline_ns {
            timer.armed = true;
            timer.wake_deadline_ns = deadline;
        } else {
            timer.armed = false;
            timer.wake_deadline_ns = 0;
        }
        self.timer_deadlines.set(idx,deadline_ns);
        Ok(previous)
    }

    pub fn delete_timer(&mut self, owner: ProcessId, id: u64) -> Result<(), TimerError> {
        let idx = self.locate_timer(owner, id)?;
        self.timers[idx] = None;
        self.timer_deadlines.remove(idx);
        Ok(())
    }

    pub fn release_thread(&mut self, thread: ThreadId) {
        for (i,entry) in self.sleeps.iter_mut().enumerate() {
            if entry.is_some_and(|sleep| sleep.thread == Some(thread)) {
                *entry = None; self.sleep_deadlines.remove(i);
            }
        }
    }

    pub fn release_process(&mut self, owner: ProcessId) {
        let mut idx = 0usize;
        while idx < SLEEP_CAP {
            if let Some(entry) = self.sleeps[idx] {
                if entry.process == owner {
                    self.sleeps[idx] = None; self.sleep_deadlines.remove(idx);
                }
            }
            idx += 1;
        }
        idx = 0;
        while idx < TIMER_CAP {
            if let Some(timer) = self.timers[idx] {
                if timer.owner == owner {
                    self.timers[idx] = None; self.timer_deadlines.remove(idx);
                }
            }
            idx += 1;
        }
    }

    pub fn expire_timer(&mut self, now_ns: u128) -> Option<ExpiredTimer> {
        let idx=self.timer_deadlines.pop_due(now_ns)?;
        let mut timer=self.timers[idx]?;
        let result=ExpiredTimer{owner:timer.owner,id:timer.id};
        if timer.interval_ns>0 {
            // Preserve phase and coalesce missed periods without looping.
            let missed=now_ns.saturating_sub(timer.wake_deadline_ns)/timer.interval_ns;
            let next=missed.checked_add(1).and_then(|n|n.checked_mul(timer.interval_ns))
                .and_then(|n|timer.wake_deadline_ns.checked_add(n));
            timer.armed=next.is_some();timer.wake_deadline_ns=next.unwrap_or(0);
            self.timers[idx]=Some(timer);self.timer_deadlines.set(idx,next);
        }else if timer.id==0{self.timers[idx]=None;}
        else{timer.armed=false;timer.wake_deadline_ns=0;self.timers[idx]=Some(timer);}
        Some(result)
    }

    fn locate_timer(&self, owner: ProcessId, id: u64) -> Result<usize, TimerError> {
        let mut idx = 0usize;
        while idx < TIMER_CAP {
            if let Some(timer) = self.timers[idx] {
                if timer.owner == owner && timer.id == id {
                    return Ok(idx);
                }
            }
            idx += 1;
        }
        Err(TimerError::InvalidTimer)
    }

    fn allocate_timer_id(&mut self, owner: ProcessId) -> u64 {
        let start = self.next_timer_id.max(1);
        let mut candidate = start;
        loop {
            if self.locate_timer(owner, candidate).is_err() {
                self.next_timer_id = candidate.wrapping_add(1).max(1);
                return candidate;
            }
            candidate = candidate.wrapping_add(1).max(1);
            if candidate == start {
                // Exhaustion is practically unreachable with fixed slots; fall back to 1.
                return 1;
            }
        }
    }
}

#[cfg(test)]
mod alarm_tests {
    use super::*;
    #[test]
    fn alarm_replaces_cancels_and_expires_once_per_process() {
        let mut t=TimerManager::<4,4>::new();
        let a=ProcessId::new(2);
        let b=ProcessId::new(3);
        assert_eq!(t.set_alarm(a,0,5),Ok(0));
        assert_eq!(t.set_alarm(b,0,1),Ok(0));
        assert_eq!(t.set_alarm(a,1_500_000_000,2),Ok(4));
        assert_eq!(t.expire_timer(1_500_000_000),Some(ExpiredTimer{owner:b,id:0}));
        assert_eq!(t.expire_timer(1_500_000_000),None);
        assert_eq!(t.set_alarm(a,2_500_000_000,0),Ok(1));
        assert_eq!(t.expire_timer(5_000_000_000),None);
        assert_eq!(t.set_alarm(a,5_000_000_000,1),Ok(0));
        assert_eq!(t.expire_timer(6_000_000_000),Some(ExpiredTimer{owner:a,id:0}));
        assert_eq!(t.expire_timer(6_000_000_000),None);
    }
}


#[cfg(test)]
mod deadline_tests{
    use super::*;
    #[test]
    fn heap_orders_and_cancels_reused_slots(){
        let mut q=DeadlineQueue::<8>::new();
        q.set(0,Some(50));q.set(1,Some(10));q.set(2,Some(20));q.set(3,Some(10));
        q.set(1,Some(60));q.remove(2);q.set(2,Some(15));
        assert_eq!(q.pop_due(9),None);
        assert_eq!(q.pop_due(10),Some(3));
        assert_eq!(q.pop_due(15),Some(2));
        assert_eq!(q.pop_due(50),Some(0));
        assert_eq!(q.pop_due(60),Some(1));assert_eq!(q.next(),None);
    }
    #[test]
    fn deadline_heap_matches_reference_over_repeated_slot_updates(){
        let mut q=DeadlineQueue::<16>::new();
        let mut refq=[None;16];let mut seed=19u64;
        for step in 0..2000{
            seed=seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let slot=(seed>>32) as usize%16;
            let deadline=((seed>>24)%1000) as u128;
            if step%3==0{q.remove(slot);refq[slot]=None;}
            else{q.set(slot,Some(deadline));refq[slot]=Some(deadline);}
            let now=(step%1000) as u128;
            let expected=refq.iter().enumerate().filter_map(|(i,d)|d.map(|d|(d,i)))
                .filter(|(d,_)|*d<=now).min().map(|(_,i)|i);
            assert_eq!(q.pop_due(now),expected);
            if let Some(i)=expected{refq[i]=None;}
            assert_eq!(q.next(),refq.iter().flatten().copied().min());
        }
    }
    #[test]
    fn periodic_timers_skip_missed_intervals_without_drift(){
        let mut m=TimerManager::<4,4>::new();let p=ProcessId::new(1);
        let id=m.create_timer(p).unwrap();
        m.set_timer(p,id,Some(100),10).unwrap();
        assert_eq!(m.expire_timer(137),Some(ExpiredTimer{owner:p,id}));
        assert_eq!(m.timer(p,id).unwrap().wake_deadline_ns,140);
        assert_eq!(m.expire_timer(137),None);
        m.delete_timer(p,id).unwrap();
        assert_eq!(m.expire_timer(1000),None);
    }
}
