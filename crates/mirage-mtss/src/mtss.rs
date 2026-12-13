//! Fixed-capacity MTSS scheduler facade.
//!
//! The facade in this module is intentionally allocation-free by default. It
//! keeps task/thread descriptors in caller-sized arrays and uses the portable
//! run queue from [`crate::run_queue`]. Policy remains outside this crate; MTSS
//! only validates lifecycle transitions, maintains scheduler-visible state, and
//! emits minimal scheduling decisions.

use crate::{
    lifecycle::{LifecycleReason, MtssEvent, MtssEventKind, MtssEventSink},
    run_queue::MtssThreadScheduleRecord,
    scheduler::ScheduleDecision,
    stats::MtssStats,
    types::{
        AddressSpaceId, CpuId, MtssError, Priority, Task, TaskId, TaskState, Thread, ThreadId,
        ThreadState, Timeslice, Timestamp,
    },
};

/// Dense logical processor slots, independent of physical APIC IDs.
pub const MAX_EXECUTORS: usize = 256;
const CPU_WORDS: usize = (MAX_EXECUTORS + 63) / 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuSet([u64; CPU_WORDS]);
impl CpuSet {
    pub const EMPTY: Self = Self([0; CPU_WORDS]);
    pub const BSP: Self = Self([1, 0, 0, 0]);
    pub const ALL: Self = Self([u64::MAX; CPU_WORDS]);
    pub const fn from_words(words:[u64;4])->Self {Self(words)}
    pub const fn words(self)->[u64;4] {self.0}
    pub fn intersection(self,other:Self)->Self {
        let mut out=Self::EMPTY;
        for i in 0..CPU_WORDS {out.0[i]=self.0[i]&other.0[i];}
        out
    }
    /// Visit only populated bits, rather than scanning all 256 CPU slots.
    pub fn iter(self) -> impl Iterator<Item=usize> {
        self.0.into_iter().enumerate().flat_map(|(word, mut bits)| {
            core::iter::from_fn(move || {
                if bits == 0 { return None; }
                let bit=bits.trailing_zeros() as usize;
                bits &= bits-1;
                Some(word*64+bit)
            })
        })
    }
    pub fn iter_from(self, start: usize) -> impl Iterator<Item=usize> {
        let start=start%MAX_EXECUTORS;
        self.iter().filter(move |&cpu|cpu>=start)
            .chain(self.iter().filter(move |&cpu|cpu<start))
    }
    pub fn first(self)->Option<usize>{self.iter().next()}
    pub fn insert(&mut self, cpu: usize) -> bool {
        if cpu >= MAX_EXECUTORS { return false; }
        self.0[cpu / 64] |= 1u64 << (cpu % 64);
        true
    }
    pub fn contains(self, cpu: usize) -> bool {
        cpu < MAX_EXECUTORS && self.0[cpu / 64] & (1u64 << (cpu % 64)) != 0
    }
    pub fn is_empty(self) -> bool { self.0.iter().all(|w| *w == 0) }
    pub fn is_subset(self, other: Self) -> bool {
        self.0.iter().zip(other.0.iter()).all(|(a,b)| *a & !*b == 0)
    }
    pub fn count(self) -> usize { self.0.iter().map(|w| w.count_ones() as usize).sum() }
}
impl core::fmt::LowerHex for CpuSet {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if f.alternate() { f.write_str("0x")?; }
        let highest=self.0.iter().rposition(|w| *w != 0).unwrap_or(0);
        write!(f,"{:x}",self.0[highest])?;
        for i in (0..highest).rev() { write!(f,"{:016x}",self.0[i])?; }
        Ok(())
    }
}

type ScheduleRecord = MtssThreadScheduleRecord<ThreadId, TaskId, Priority>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct QueuedThread { cpu: usize, record: ScheduleRecord, allowed: CpuSet }

/// Persistent CPU-local linked FIFO queues sharing one bounded node pool.
/// Local admission and removal are O(1), with no shifting or allocation.
/// The BSP still owns mutations; this is not yet a concurrent queue.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SharedRunQueues<const N: usize> {
    entries:[Option<QueuedThread>;N],
    next:[usize;N],
    prev:[usize;N],
    head:[usize;MAX_EXECUTORS],
    tail:[usize;MAX_EXECUTORS],
    free:usize,
    len:usize,
    counts:[usize;MAX_EXECUTORS],
}
impl<const N:usize> SharedRunQueues<N>{
    const NONE:usize=usize::MAX;
    const fn new()->Self{
        let mut next=[Self::NONE;N];
        let mut i=0;
        while i+1<N{next[i]=i+1;i+=1;}
        Self{entries:[None;N],next,prev:[Self::NONE;N],
            head:[Self::NONE;MAX_EXECUTORS],tail:[Self::NONE;MAX_EXECUTORS],
            free:if N==0{Self::NONE}else{0},len:0,counts:[0;MAX_EXECUTORS]}
    }
    fn attach(&mut self,i:usize,cpu:usize){
        let tail=self.tail[cpu];
        self.prev[i]=tail;self.next[i]=Self::NONE;
        if tail==Self::NONE{self.head[cpu]=i;}else{self.next[tail]=i;}
        self.tail[cpu]=i;self.counts[cpu]+=1;
    }
    fn detach(&mut self,i:usize,cpu:usize){
        let (p,n)=(self.prev[i],self.next[i]);
        if p==Self::NONE{self.head[cpu]=n;}else{self.next[p]=n;}
        if n==Self::NONE{self.tail[cpu]=p;}else{self.prev[n]=p;}
        self.prev[i]=Self::NONE;self.next[i]=Self::NONE;
        self.counts[cpu]-=1;
    }
    fn enqueue(&mut self,cpu:usize,record:ScheduleRecord,allowed:CpuSet)->Result<(),MtssError>{
        if self.free==Self::NONE{return Err(MtssError::RunQueueFull);}
        let i=self.free;self.free=self.next[i];
        self.entries[i]=Some(QueuedThread{cpu,record,allowed});
        self.attach(i,cpu);self.len+=1;Ok(())
    }
    fn remove_at(&mut self,i:usize)->ScheduleRecord{
        let item=self.entries[i].take().expect("runnable pool entry");
        self.detach(i,item.cpu);
        self.next[i]=self.free;self.free=i;self.len-=1;
        item.record
    }
    fn next(&mut self,cpu:usize)->Option<ScheduleRecord>{
        let i=self.head[cpu];
        if i==Self::NONE{return None;}
        debug_assert!(self.entries[i].is_some_and(|e|e.allowed.contains(cpu)));
        Some(self.remove_at(i))
    }
    fn steal(&mut self,cpu:usize,nodes:&[u32;MAX_EXECUTORS])->Option<(ScheduleRecord,usize)>{
        let mut best=None;
        let mut score=(false,0);
        for donor in 0..MAX_EXECUTORS{
            if donor==cpu||self.counts[donor]==0{continue;}
            let candidate=(nodes[donor]==nodes[cpu],self.counts[donor]);
            if best.is_some()&&candidate<=score{continue;}
            let mut i=self.head[donor];
            while i!=Self::NONE{
                if self.entries[i].is_some_and(|r|r.allowed.contains(cpu)){
                    best=Some(i);score=candidate;break;
                }
                i=self.next[i];
            }
        }
        best.map(|i|{let donor=self.entries[i].unwrap().cpu;(self.remove_at(i),donor)})
    }
    fn move_to(&mut self,i:usize,cpu:usize){
        let old=self.entries[i].expect("runnable pool entry").cpu;
        if old==cpu{return;}
        self.detach(i,old);
        self.entries[i].as_mut().unwrap().cpu=cpu;
        self.attach(i,cpu);
    }
    fn update_affinity(&mut self,thread:ThreadId,allowed:CpuSet,online:CpuSet){
        for i in 0..N{
            let Some(e)=self.entries[i] else{continue;};
            if e.record.thread!=thread{continue;}
            self.entries[i].as_mut().unwrap().allowed=allowed;
            if !allowed.contains(e.cpu)||!online.contains(e.cpu){
                let cpu=allowed.intersection(online).first().or_else(||allowed.first()).expect("nonempty affinity");
                self.move_to(i,cpu);
            }
        }
    }
    fn contains_thread(&self,thread:ThreadId)->bool{
        self.entries.iter().flatten().any(|e|e.record.thread==thread)
    }
    fn remove_thread(&mut self,thread:ThreadId){
        for i in 0..N{
            if self.entries[i].is_some_and(|e|e.record.thread==thread){self.remove_at(i);}
        }
    }
    fn reclaim_disabled(&mut self,mask:CpuSet){
        for i in 0..N{
            let Some(e)=self.entries[i] else{continue;};
            if !mask.contains(e.cpu){
                if let Some(cpu)=e.allowed.intersection(mask).first(){self.move_to(i,cpu);}
            }
        }
    }
}

/// Default number of task slots retained by [`Mtss`].
pub const DEFAULT_MAX_TASKS: usize = 64;
/// Default number of thread slots retained by [`Mtss`].
pub const DEFAULT_MAX_THREADS: usize = 256;
/// Default number of runnable thread records retained by [`Mtss`].
pub const DEFAULT_RUN_QUEUE_DEPTH: usize = 256;
/// Default number of scheduler events retained by [`Mtss`].
pub const DEFAULT_EVENT_QUEUE_DEPTH: usize = 256;

/// Configuration for an MTSS scheduler instance.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MtssConfig {
    /// CPU whose run queue is represented by this scheduler instance.
    pub cpu: CpuId,
    /// Initial monotonic scheduler timestamp.
    pub initial_time: Timestamp,
    /// Default time slice assigned to newly-created threads.
    pub default_timeslice: Timeslice,
}

impl MtssConfig {
    /// Build a configuration for one CPU with a default four-tick time slice.
    pub const fn new(cpu: CpuId) -> Self {
        Self {
            cpu,
            initial_time: Timestamp::from_ticks(0),
            default_timeslice: Timeslice::from_ticks(4),
        }
    }

    /// Override the initial scheduler timestamp.
    pub const fn with_initial_time(mut self, initial_time: Timestamp) -> Self {
        self.initial_time = initial_time;
        self
    }

    /// Override the default thread time slice.
    pub const fn with_default_timeslice(mut self, default_timeslice: Timeslice) -> Self {
        self.default_timeslice = default_timeslice;
        self
    }
}

impl Default for MtssConfig {
    fn default() -> Self {
        Self::new(CpuId::new(0))
    }
}

/// Stable handle returned by MTSS create/admission calls.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct MtssHandle {
    pub task: TaskId,
    pub thread: Option<ThreadId>,
}

impl MtssHandle {
    pub const fn task(task: TaskId) -> Self {
        Self { task, thread: None }
    }

    pub const fn thread(task: TaskId, thread: ThreadId) -> Self {
        Self {
            task,
            thread: Some(thread),
        }
    }
}

/// Allocation-free MTSS scheduler state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Mtss<
    const MAX_TASKS: usize = DEFAULT_MAX_TASKS,
    const MAX_THREADS: usize = DEFAULT_MAX_THREADS,
    const RUN_QUEUE_DEPTH: usize = DEFAULT_RUN_QUEUE_DEPTH,
    const EVENT_QUEUE_DEPTH: usize = DEFAULT_EVENT_QUEUE_DEPTH,
> {
    config: MtssConfig,
    now: Timestamp,
    current: Option<ThreadId>,
    // BSP-owned reservations for physical execution; no concurrent mutation.
    reserved: [Option<ThreadId>; MAX_EXECUTORS],
    tasks: [Option<Task>; MAX_TASKS],
    threads: [Option<Thread>; MAX_THREADS],
    affinity: [CpuSet; MAX_THREADS],
    last_executor: [Option<usize>; MAX_THREADS],
    nodes: [u32; MAX_EXECUTORS],
    run_queues: SharedRunQueues<RUN_QUEUE_DEPTH>,
    cpu_mask: CpuSet,
    admission_cursor: usize,
    current_cpu: usize,
    steals: u64,
    remote_steals:u64,
    stats: MtssStats,
    need_resched: bool,
    events: [Option<MtssEvent>; EVENT_QUEUE_DEPTH],
    event_head: usize,
    event_len: usize,
    dropped_events: u64,
}

impl<
        const MAX_TASKS: usize,
        const MAX_THREADS: usize,
        const RUN_QUEUE_DEPTH: usize,
        const EVENT_QUEUE_DEPTH: usize,
    > Mtss<MAX_TASKS, MAX_THREADS, RUN_QUEUE_DEPTH, EVENT_QUEUE_DEPTH>
{
    /// Create a fixed-capacity MTSS scheduler instance.
    pub const fn new(config: MtssConfig) -> Self {
        Self {
            config,
            now: config.initial_time,
            current: None,
            reserved: [None; MAX_EXECUTORS],
            tasks: [None; MAX_TASKS],
            threads: [None; MAX_THREADS],
            affinity: [CpuSet::ALL;MAX_THREADS],
            last_executor: [None;MAX_THREADS],
            nodes: [0;MAX_EXECUTORS],
            run_queues: SharedRunQueues::new(),
            cpu_mask: CpuSet::BSP,
            admission_cursor: 0,
            current_cpu: 0,
            steals: 0,remote_steals:0,
            stats: MtssStats::new(),
            need_resched: false,
            events: [None; EVENT_QUEUE_DEPTH],
            event_head: 0,
            event_len: 0,
            dropped_events: 0,
        }
    }

    /// Return the scheduler accounting snapshot.
    pub const fn stats(&self) -> MtssStats {
        self.stats
    }

    /// Return the currently running thread, if any.
    pub const fn current(&self) -> Option<ThreadId> {
        self.current
    }

    /// Move a selected Running thread into a CPU reservation while the
    /// sole scheduler owner selects other runnable threads. The reservation
    /// is not an enqueue; only completion or cancellation may release it.
    pub fn reserve_current_on(&mut self, cpu: usize, thread: ThreadId) -> Result<(), MtssError> {
        if cpu >= self.reserved.len() || self.current != Some(thread)
            || self.reserved[cpu].is_some() || self.reserved.contains(&Some(thread)) {
            return Err(MtssError::AlreadyCurrent);
        }
        if self.thread(thread)?.state != ThreadState::Running {return Err(MtssError::InvalidThread);}
        self.reserved[cpu] = self.current.take();
        if let Some(i)=self.find_thread_index(thread){self.last_executor[i]=Some(cpu);}
        Ok(())
    }

    pub fn reserved_on(&self, cpu: usize) -> Option<ThreadId> {
        self.reserved.get(cpu).copied().flatten()
    }

    /// Attach a completed physical slice to the legacy lifecycle API.
    /// Caller must have joined all physical executors before calling this.
    pub fn resume_reserved_on(&mut self, cpu: usize, thread: ThreadId) -> Result<(), MtssError> {
        if self.current.is_some() || self.reserved_on(cpu) != Some(thread) {
            return Err(MtssError::AlreadyCurrent);
        }
        if self.thread(thread)?.state != ThreadState::Running {return Err(MtssError::InvalidThread);}
        self.reserved[cpu] = None;
        self.current = Some(thread);
        self.current_cpu = cpu;
        Ok(())
    }

    /// Charge one hardware execution slice without advancing global wall time.
    pub fn charge_current_slice(&mut self) -> Result<(), MtssError> {
        let thread = self.current.ok_or(MtssError::InvalidThread)?;
        self.thread_mut(thread)?.accumulate_cpu_time(1);
        self.with_task_mut_for_thread(thread, |task| task.accumulate_cpu_time(1))
    }

    /// Return whether the current CPU owes a reschedule after a deferred preemption.
    pub const fn need_resched(&self) -> bool {
        self.need_resched
    }

    /// Return the number of queued MTSS events waiting to be drained.
    pub const fn pending_events(&self) -> usize {
        self.event_len
    }

    /// Return the number of events dropped because the fixed event ring was full.
    pub const fn dropped_events(&self) -> u64 {
        self.dropped_events
    }

    /// Drain the oldest MTSS event from the internal fixed-capacity ring.
    pub fn drain_event(&mut self) -> Option<MtssEvent> {
        if self.event_len == 0 {
            return None;
        }
        let event = self.events[self.event_head].take();
        self.event_head = (self.event_head + 1) % EVENT_QUEUE_DEPTH;
        self.event_len -= 1;
        event
    }

    /// Drain all queued events into a caller-provided sink.
    pub fn drain_events_to<S: MtssEventSink + ?Sized>(&mut self, sink: &mut S) -> usize {
        let mut drained = 0usize;
        while let Some(event) = self.drain_event() {
            sink.record_mtss_event(event);
            drained += 1;
        }
        drained
    }

    /// Create and admit a task into the runnable task set.
    pub fn create_task(
        &mut self,
        id: TaskId,
        parent: Option<TaskId>,
        address_space: AddressSpaceId,
        priority: Priority,
    ) -> Result<MtssHandle, MtssError> {
        if self.find_task_index(id).is_some() {
            return Err(MtssError::InvalidTask);
        }
        let slot = self.free_task_slot().ok_or(MtssError::TaskTableFull)?;
        let mut task = Task::new(id, parent, address_space, priority);
        task.admit()?;
        self.tasks[slot] = Some(task);
        self.stats = self.stats.with_task_admission();
        self.emit(MtssEvent::task(MtssEventKind::TaskCreated, id, self.now));
        Ok(MtssHandle::task(id))
    }

    /// Create a thread in an existing runnable task.
    pub fn create_thread(
        &mut self,
        task: TaskId,
        thread: ThreadId,
        priority: Priority,
    ) -> Result<MtssHandle, MtssError> {
        if self.find_thread_index(thread).is_some() {
            return Err(MtssError::InvalidThread);
        }
        let task_index = self.find_task_index(task).ok_or(MtssError::InvalidTask)?;
        let task_state = self.tasks[task_index].ok_or(MtssError::InvalidTask)?.state;
        if !task_state.may_schedule() {
            return Err(MtssError::InvalidTaskTransition {
                from: task_state,
                to: TaskState::Runnable,
            });
        }
        let slot = self.free_thread_slot().ok_or(MtssError::ThreadTableFull)?;
        self.affinity[slot]=CpuSet::ALL;
        self.last_executor[slot]=None;
        self.threads[slot] = Some(Thread::new(
            thread,
            task,
            priority,
            self.config.default_timeslice,
        ));
        self.with_task_mut(task, |task| task.increment_thread_count())?;
        self.emit(MtssEvent::thread(
            MtssEventKind::ThreadCreated,
            task,
            thread,
            None,
            self.now,
        ));
        Ok(MtssHandle::thread(task, thread))
    }

    /// Validate a thread transition into `Ready` and append it to the run queue.
    pub fn enqueue_thread(&mut self, thread: ThreadId) -> Result<(), MtssError> {
        self.ensure_run_queue_capacity()?;
        if self.current==Some(thread) || self.reserved.contains(&Some(thread)) {return Err(MtssError::AlreadyCurrent);}
        // An already queued Ready thread needs no duplicate admission.
        if self.run_queues.contains_thread(thread){return Ok(());}
        let (record, task) = {
            let thread = self.thread_mut(thread)?;
            let previous = thread.state;
            if previous != ThreadState::Ready {
                thread.transition(ThreadState::Ready)?;
            }
            (Self::schedule_record(*thread), thread.task)
        };
        let allowed=self.thread_affinity(thread)?;
        let cpu=self.preferred_admission(thread,allowed);
        self.run_queues.enqueue(cpu,record,allowed)?;
        self.stats = self.stats.with_admission();
        self.emit(MtssEvent::thread(
            MtssEventKind::ThreadRunnable,
            task,
            thread,
            Some(self.config.cpu),
            self.now,
        ));
        Ok(())
    }

    /// Pick the next runnable thread and mark it running.
    pub fn pick_next(&mut self) -> Result<Option<ScheduleDecision>, MtssError> {
        self.pick_next_on(0)
    }

    /// Enable physical queues without losing work on a disabled CPU.
    /// Caller retains exclusive scheduler ownership across this operation.
    pub fn set_executor_mask(&mut self, mask:u8) {
        let mut cpus=CpuSet::BSP;
        for cpu in 1..8 { if mask & (1u8<<cpu)!=0 { cpus.insert(cpu); } }
        self.set_executor_set(cpus);
    }
    pub fn set_executor_set(&mut self, mut mask:CpuSet) {
        mask.insert(0);
        if self.cpu_mask==mask {return;}
        self.cpu_mask=mask;
        self.run_queues.reclaim_disabled(mask);
    }

    pub fn thread_affinity(&self,thread:ThreadId)->Result<CpuSet,MtssError>{
        self.find_thread_index(thread).map(|i|self.affinity[i]).ok_or(MtssError::InvalidThread)
    }
    pub fn set_thread_affinity(&mut self,thread:ThreadId,allowed:CpuSet)->Result<(),MtssError>{
        let slot=self.find_thread_index(thread).ok_or(MtssError::InvalidThread)?;
        if allowed.is_empty(){return Err(MtssError::InvalidThread);}
        self.affinity[slot]=allowed;
        self.run_queues.update_affinity(thread,allowed,self.cpu_mask);
        Ok(())
    }
    pub fn executor_set(&self)->CpuSet{self.cpu_mask}
    pub fn runnable_count(&self)->usize{self.run_queues.len}
    pub fn queued_on(&self,cpu:usize)->usize{self.run_queues.counts.get(cpu).copied().unwrap_or(0)}
    pub fn set_cpu_node(&mut self,cpu:usize,node:u32){
        if cpu<MAX_EXECUTORS{self.nodes[cpu]=node;}
    }
    // Keep a warm executor on wakeup unless it is unavailable or substantially
    // more loaded than an eligible peer. Two queued records are hysteresis.
    fn preferred_admission(&mut self,thread:ThreadId,allowed:CpuSet)->usize {
        let eligible=allowed.intersection(self.cpu_mask);
        if let Some(last)=self.find_thread_index(thread).and_then(|i|self.last_executor[i]) {
            let best=eligible.iter().min_by_key(|&c|self.run_queues.counts[c]);
            if let Some(best)=best{
                let local=eligible.iter().filter(|&c|self.nodes[c]==self.nodes[last])
                    .min_by_key(|&c|self.run_queues.counts[c]);
                if let Some(local)=local{
                    // Keep same-node cache/memory locality unless remote
                    // queue pressure is substantially lower.
                    if self.run_queues.counts[local]<=self.run_queues.counts[best].saturating_add(4){
                        if eligible.contains(last)&&self.run_queues.counts[last]<=self.run_queues.counts[local].saturating_add(2){return last;}
                        return local;
                    }
                }
                return best;
            }
        }
        self.admission_cpu(allowed)
    }
    fn admission_cpu(&mut self,allowed:CpuSet)->usize {
        if let Some(cpu)=self.cpu_mask.intersection(allowed).iter_from(self.admission_cursor).next() {
            self.admission_cursor=(cpu+1)%MAX_EXECUTORS;
            return cpu;
        }
        // Offline-only affinity remains queued, never violates the mask.
        allowed.first().expect("nonempty affinity")
    }

    pub fn work_steals(&self)->u64 {self.steals}
    pub fn remote_work_steals(&self)->u64{self.remote_steals}

    /// Prefer the local queue; steal a runnable record from the busiest
    /// other enabled queue when empty. The BSP owns queue transitions.
    pub fn pick_next_on(&mut self,cpu:usize)->Result<Option<ScheduleDecision>,MtssError>{
        self.pick_next_with_policy(cpu,true)
    }
    /// Batch first pass: reserve local work before another executor can steal it.
    pub fn pick_local_on(&mut self,cpu:usize)->Result<Option<ScheduleDecision>,MtssError>{
        self.pick_next_with_policy(cpu,false)
    }
    fn pick_next_with_policy(&mut self,cpu:usize,allow_steal:bool)->Result<Option<ScheduleDecision>,MtssError>{
        if !self.cpu_mask.contains(cpu) {return Ok(None);}
        if self.cpu_mask!=CpuSet::BSP && self.current.is_some(){return Err(MtssError::AlreadyCurrent);}
        let record=if let Some(record)=self.run_queues.next(cpu){record}
        else {
            if !allow_steal{return Ok(None);}
            let Some((record,donor))=self.run_queues.steal(cpu,&self.nodes) else{return Ok(None);};
            self.steals=self.steals.saturating_add(1);
            if self.nodes[cpu]!=self.nodes[donor]{self.remote_steals=self.remote_steals.saturating_add(1);}
            record
        };
        self.current_cpu=cpu;
        let decision=self.dispatch(record.thread,LifecycleReason::Scheduled)?;
        if let Some(i)=self.find_thread_index(record.thread){self.last_executor[i]=Some(cpu);}
        Ok(Some(decision))
    }

    /// Advance wall-clock epochs at a joined hardware batch boundary. The
    /// actual dispatched CPU work is charged separately by charge_current_slice.
    pub fn advance_wall_ticks(&mut self,ticks:u64){
        self.now=Timestamp::from_ticks(self.now.ticks().saturating_add(ticks));
    }

    /// Account one timer tick and request/perform preemption only when a slice expires.
    pub fn on_timer_tick(&mut self) -> Result<Option<ScheduleDecision>, MtssError> {
        self.on_timer_tick_with_preemption_disabled(false)
    }

    /// Account one timer tick without blocking or allocating in the interrupt path.
    ///
    /// The tick advances MTSS time, charges the running thread and its task, and
    /// consumes one tick of the running thread's time slice.  When the slice
    /// expires, MTSS sets `need_resched`. If preemption is disabled, rescheduling
    /// is deferred; otherwise MTSS requeues the current thread and picks a
    /// replacement immediately.
    pub fn on_timer_tick_with_preemption_disabled(
        &mut self,
        preemption_disabled: bool,
    ) -> Result<Option<ScheduleDecision>, MtssError> {
        self.now = Timestamp::from_ticks(self.now.ticks().saturating_add(1));
        let Some(current) = self.current else {
            return Ok(None);
        };

        let expired = {
            let thread = self.thread_mut(current)?;
            if thread.state != ThreadState::Running {
                return Err(MtssError::InvalidThreadTransition {
                    from: thread.state,
                    to: ThreadState::Running,
                });
            }
            thread.accumulate_cpu_time(1);
            thread.consume_timeslice_tick()
        };
        self.with_task_mut_for_thread(current, |task| task.accumulate_cpu_time(1))?;

        if !expired {
            return Ok(None);
        }

        self.need_resched = true;
        self.stats = self.stats.with_preemption();
        let task = self.thread(current)?.task;
        self.emit(MtssEvent::thread(
            MtssEventKind::TimesliceExpired,
            task,
            current,
            Some(self.config.cpu),
            self.now,
        ));

        if preemption_disabled {
            return Ok(None);
        }

        self.reschedule_if_needed()
    }

    /// Complete a deferred preemption once the kernel leaves a non-preemptible section.
    pub fn reschedule_if_needed(&mut self) -> Result<Option<ScheduleDecision>, MtssError> {
        if !self.need_resched {
            return Ok(None);
        }
        self.need_resched = false;
        self.yield_current()
    }

    /// Voluntarily yield the current thread and pick another runnable thread.
    pub fn yield_current(&mut self) -> Result<Option<ScheduleDecision>, MtssError> {
        let Some(current) = self.current else {
            return self.pick_next();
        };
        self.ready_current_for_requeue(current, LifecycleReason::Yielded)?;
        self.pick_next()
    }

    /// Return the current thread to the runnable queue without selecting a replacement.
    pub fn requeue_current(&mut self) -> Result<(), MtssError> {
        let Some(current) = self.current.take() else {
            return Ok(());
        };
        self.ready_current_for_requeue(current, LifecycleReason::Yielded)
    }

    /// Mark a scheduler-visible task running without touching kernel-owned process material.
    pub fn mark_task_running(&mut self, task: TaskId) -> Result<(), MtssError> {
        let task = self.task_mut(task)?;
        if task.state == TaskState::Runnable {
            task.mark_running()?;
        }
        Ok(())
    }

    /// Mark a scheduler-visible task runnable after yield or wakeup.
    pub fn mark_task_ready(&mut self, task: TaskId) -> Result<(), MtssError> {
        let task = self.task_mut(task)?;
        if task.state == TaskState::Running || task.state == TaskState::Blocked {
            task.wake()?;
        }
        Ok(())
    }

    /// Mark a scheduler-visible task blocked when it has no runnable threads.
    pub fn block_task(&mut self, task: TaskId) -> Result<(), MtssError> {
        let task = self.task_mut(task)?;
        if task.state != TaskState::Exited && task.state != TaskState::Blocked {
            task.block()?;
            self.stats = self.stats.with_task_block();
        }
        Ok(())
    }

    /// Move a thread to the blocked state and remove it from scheduling.
    pub fn block_thread(&mut self, thread: ThreadId) -> Result<(), MtssError> {
        {
            let thread = self.thread(thread)?;
            validate_thread_destination(thread.state, ThreadState::Blocked)?;
        }
        self.unschedule_thread(thread);
        let task = {
            let thread = self.thread_mut(thread)?;
            thread.block()?;
            thread.task
        };
        self.refresh_task_wait_state(task, TaskState::Blocked)?;
        self.stats = self.stats.with_block();
        self.emit(MtssEvent::thread(
            MtssEventKind::ThreadBlocked,
            task,
            thread,
            Some(self.config.cpu),
            self.now,
        ));
        Ok(())
    }

    /// Wake a blocked or sleeping thread and enqueue it for execution.
    pub fn wake_thread(&mut self, thread: ThreadId) -> Result<(), MtssError> {
        self.ensure_run_queue_capacity()?;
        let task = {
            let thread = self.thread_mut(thread)?;
            thread.wake()?;
            thread.task
        };
        self.wake_task_if_waiting(task)?;
        self.stats = self.stats.with_wakeup();
        self.enqueue_thread(thread)
    }

    /// Move a thread to the sleeping state and remove it from scheduling.
    pub fn sleep_thread(&mut self, thread: ThreadId) -> Result<(), MtssError> {
        {
            let thread = self.thread(thread)?;
            validate_thread_destination(thread.state, ThreadState::Sleeping)?;
        }
        self.unschedule_thread(thread);
        let task = {
            let thread = self.thread_mut(thread)?;
            thread.sleep()?;
            thread.task
        };
        self.refresh_task_wait_state(task, TaskState::Blocked)?;
        self.stats = self.stats.with_sleep();
        self.emit(MtssEvent::thread(
            MtssEventKind::ThreadSleeping,
            task,
            thread,
            Some(self.config.cpu),
            self.now,
        ));
        Ok(())
    }

    /// Terminate a task and all of its threads, revoking their scheduling slots.
    pub fn terminate_task(&mut self, task: TaskId) -> Result<(), MtssError> {
        let previous = self.task_mut(task)?.terminate()?;
        let mut idx = 0;
        while idx < MAX_THREADS {
            if let Some(mut thread) = self.threads[idx] {
                if thread.task == task {
                    self.unschedule_thread(thread.id);
                    thread.terminate()?;
                    self.threads[idx] = Some(thread);
                    self.stats = self.stats.with_completion();
                    self.emit(MtssEvent::thread(
                        MtssEventKind::ThreadExited,
                        task,
                        thread.id,
                        Some(self.config.cpu),
                        self.now,
                    ));
                }
            }
            idx += 1;
        }
        if previous != TaskState::Exited {
            self.stats = self.stats.with_task_completion();
        }
        self.emit(MtssEvent::task(
            MtssEventKind::TaskTerminated,
            task,
            self.now,
        ));
        Ok(())
    }

    /// Mark one thread as exited and remove it from scheduling.
    pub fn exit_thread(&mut self, thread: ThreadId) -> Result<(), MtssError> {
        self.unschedule_thread(thread);
        let task = {
            let thread = self.thread_mut(thread)?;
            thread.terminate()?;
            thread.task
        };
        self.with_task_mut(task, |task| task.decrement_thread_count())?;
        self.stats = self.stats.with_completion();
        self.emit(MtssEvent::thread(
            MtssEventKind::ThreadExited,
            task,
            thread,
            Some(self.config.cpu),
            self.now,
        ));
        Ok(())
    }

    /// Reclaim a dead thread without reaping its still-live task.
    /// Exit already removes queue entries and updates the task thread count.
    pub fn reap_thread(&mut self, thread: ThreadId) -> Result<(), MtssError> {
        let index = self.find_thread_index(thread).ok_or(MtssError::InvalidThread)?;
        let entry = self.threads[index].ok_or(MtssError::InvalidThread)?;
        if entry.state != ThreadState::Dead {
            return Err(MtssError::InvalidThreadTransition {
                from: entry.state, to: ThreadState::Dead,
            });
        }
        self.unschedule_thread(thread);
        self.threads[index] = None;
        Ok(())
    }

    /// Move a suspect task into containment and remove its runnable threads.
    pub fn contain_task(&mut self, task: TaskId) -> Result<(), MtssError> {
        {
            let task = self.task_mut(task)?;
            if task.state != TaskState::Blocked {
                task.suspect()?;
            }
        }
        self.emit(MtssEvent::task(MtssEventKind::TaskSuspect, task, self.now));
        self.task_mut(task)?.contain()?;
        let mut idx = 0;
        while idx < MAX_THREADS {
            if let Some(thread) = self.threads[idx] {
                if thread.task == task {
                    self.unschedule_thread(thread.id);
                }
            }
            idx += 1;
        }
        self.stats = self.stats.with_containment();
        self.emit(MtssEvent::task(
            MtssEventKind::TaskContained,
            task,
            self.now,
        ));
        Ok(())
    }

    /// Reap a terminated task and release its fixed-capacity table entries.
    pub fn reap_task(&mut self, task: TaskId) -> Result<(), MtssError> {
        let task_index = self.find_task_index(task).ok_or(MtssError::InvalidTask)?;
        let task_state = self.tasks[task_index].ok_or(MtssError::InvalidTask)?.state;
        if task_state != TaskState::Exited {
            return Err(MtssError::InvalidTaskTransition {
                from: task_state,
                to: TaskState::Exited,
            });
        }

        let mut idx = 0;
        while idx < MAX_THREADS {
            if let Some(thread) = self.threads[idx] {
                if thread.task == task && thread.state != ThreadState::Dead {
                    return Err(MtssError::InvalidThreadTransition {
                        from: thread.state,
                        to: ThreadState::Dead,
                    });
                }
            }
            idx += 1;
        }

        self.tasks[task_index]
            .as_mut()
            .ok_or(MtssError::InvalidTask)?
            .reap()?;

        idx = 0;
        while idx < MAX_THREADS {
            if let Some(thread) = self.threads[idx] {
                if thread.task == task {
                    self.threads[idx] = None;
                }
            }
            idx += 1;
        }
        self.tasks[task_index] = None;
        self.stats = self.stats.with_reap();
        self.emit(MtssEvent::task(MtssEventKind::TaskReaped, task, self.now));
        Ok(())
    }

    fn dispatch(
        &mut self,
        thread: ThreadId,
        _reason: LifecycleReason,
    ) -> Result<ScheduleDecision, MtssError> {
        let previous = self.current;
        let default_timeslice = self.config.default_timeslice;
        let task = {
            let thread = self.thread_mut(thread)?;
            thread.mark_running()?;
            thread.reset_timeslice(default_timeslice);
            thread.task
        };
        self.with_task_mut(task, |task| {
            if task.state == TaskState::Runnable {
                let _ = task.mark_running();
            }
        })?;
        self.current = Some(thread);
        self.stats = self.stats.with_context_switch();
        self.emit(MtssEvent::thread(
            MtssEventKind::ThreadRunning,
            task,
            thread,
            Some(self.config.cpu),
            self.now,
        ));
        Ok(ScheduleDecision::new(
            if self.cpu_mask==CpuSet::BSP {self.config.cpu}else{CpuId::new(self.current_cpu as u32)},
            previous,
            thread,
            self.now,
        ))
    }

    fn ready_current_for_requeue(
        &mut self,
        thread: ThreadId,
        _reason: LifecycleReason,
    ) -> Result<(), MtssError> {
        self.ensure_run_queue_capacity()?;
        let default_timeslice = self.config.default_timeslice;
        let (record, task) = {
            let thread = self.thread_mut(thread)?;
            thread.mark_ready()?;
            thread.reset_timeslice(default_timeslice);
            (Self::schedule_record(*thread), thread.task)
        };
        let allowed=self.thread_affinity(thread)?;
        let cpu=if self.cpu_mask.contains(self.current_cpu) && allowed.contains(self.current_cpu) {self.current_cpu}else{self.admission_cpu(allowed)};
        self.run_queues.enqueue(cpu,record,allowed)?;
        self.emit(MtssEvent::thread(
            MtssEventKind::ThreadRunnable,
            task,
            thread,
            Some(self.config.cpu),
            self.now,
        ));
        Ok(())
    }

    fn schedule_record(thread: Thread) -> MtssThreadScheduleRecord<ThreadId, TaskId, Priority> {
        MtssThreadScheduleRecord::new(
            thread.id,
            thread.task,
            thread.priority,
            timeslice_budget_u8(thread.timeslice),
        )
    }

    fn refresh_task_wait_state(
        &mut self,
        task: TaskId,
        waiting_state: TaskState,
    ) -> Result<(), MtssError> {
        let has_schedulable = self.any_schedulable_thread(task);
        let task = self.task_mut(task)?;
        if has_schedulable {
            if task.state != TaskState::Runnable && task.state != TaskState::Running {
                task.wake()?;
            }
        } else if task.state != waiting_state {
            task.transition(waiting_state)?;
            if waiting_state == TaskState::Blocked {
                self.stats = self.stats.with_task_block();
            }
        }
        Ok(())
    }

    fn wake_task_if_waiting(&mut self, task: TaskId) -> Result<(), MtssError> {
        let task = self.task_mut(task)?;
        if matches!(task.state, TaskState::Blocked) {
            task.wake()?;
        }
        Ok(())
    }

    fn any_schedulable_thread(&self, task: TaskId) -> bool {
        let mut idx = 0;
        while idx < MAX_THREADS {
            if let Some(thread) = self.threads[idx] {
                if thread.task == task && thread.state.may_schedule() {
                    return true;
                }
            }
            idx += 1;
        }
        false
    }

    fn ensure_run_queue_capacity(&self) -> Result<(), MtssError> {
        if self.run_queues.len >= RUN_QUEUE_DEPTH {
            Err(MtssError::RunQueueFull)
        } else {
            Ok(())
        }
    }

    fn emit(&mut self, event: MtssEvent) {
        if EVENT_QUEUE_DEPTH == 0 {
            self.dropped_events = self.dropped_events.saturating_add(1);
            return;
        }

        if self.event_len == EVENT_QUEUE_DEPTH {
            self.events[self.event_head] = Some(event);
            self.event_head = (self.event_head + 1) % EVENT_QUEUE_DEPTH;
            self.dropped_events = self.dropped_events.saturating_add(1);
            return;
        }

        let tail = (self.event_head + self.event_len) % EVENT_QUEUE_DEPTH;
        self.events[tail] = Some(event);
        self.event_len += 1;
    }

    fn unschedule_thread(&mut self, thread: ThreadId) {
        self.run_queues.remove_thread(thread);
        if self.current == Some(thread) {
            self.current = None;
        }
        for slot in &mut self.reserved {if *slot == Some(thread) {*slot = None;}}
    }

    fn with_task_mut_for_thread(
        &mut self,
        thread: ThreadId,
        f: impl FnOnce(&mut Task),
    ) -> Result<(), MtssError> {
        let task = self.thread(thread)?.task;
        self.with_task_mut(task, f)
    }

    fn with_task_mut(&mut self, task: TaskId, f: impl FnOnce(&mut Task)) -> Result<(), MtssError> {
        let task = self.task_mut(task)?;
        f(task);
        Ok(())
    }

    fn thread(&self, thread: ThreadId) -> Result<Thread, MtssError> {
        let idx = self
            .find_thread_index(thread)
            .ok_or(MtssError::InvalidThread)?;
        self.threads[idx].ok_or(MtssError::InvalidThread)
    }

    fn task_mut(&mut self, task: TaskId) -> Result<&mut Task, MtssError> {
        let idx = self.find_task_index(task).ok_or(MtssError::InvalidTask)?;
        self.tasks[idx].as_mut().ok_or(MtssError::InvalidTask)
    }

    fn thread_mut(&mut self, thread: ThreadId) -> Result<&mut Thread, MtssError> {
        let idx = self
            .find_thread_index(thread)
            .ok_or(MtssError::InvalidThread)?;
        self.threads[idx].as_mut().ok_or(MtssError::InvalidThread)
    }

    fn find_task_index(&self, task: TaskId) -> Option<usize> {
        let mut idx = 0;
        while idx < MAX_TASKS {
            if let Some(entry) = self.tasks[idx] {
                if entry.id == task {
                    return Some(idx);
                }
            }
            idx += 1;
        }
        None
    }

    fn find_thread_index(&self, thread: ThreadId) -> Option<usize> {
        let mut idx = 0;
        while idx < MAX_THREADS {
            if let Some(entry) = self.threads[idx] {
                if entry.id == thread {
                    return Some(idx);
                }
            }
            idx += 1;
        }
        None
    }

    fn free_task_slot(&self) -> Option<usize> {
        let mut idx = 0;
        while idx < MAX_TASKS {
            if self.tasks[idx].is_none() {
                return Some(idx);
            }
            idx += 1;
        }
        None
    }

    fn free_thread_slot(&self) -> Option<usize> {
        let mut idx = 0;
        while idx < MAX_THREADS {
            if self.threads[idx].is_none() {
                return Some(idx);
            }
            idx += 1;
        }
        None
    }
}

fn validate_thread_destination(from: ThreadState, to: ThreadState) -> Result<(), MtssError> {
    crate::types::valid_thread_transition(from, to)
        .then_some(())
        .ok_or(MtssError::InvalidThreadTransition { from, to })
}

const fn timeslice_budget_u8(timeslice: Timeslice) -> u8 {
    if timeslice.ticks() == 0 {
        1
    } else if timeslice.ticks() > u8::MAX as u64 {
        u8::MAX
    } else {
        timeslice.ticks() as u8
    }
}

#[cfg(test)]
mod physical_reservation_tests {
    use super::*;
    #[test]
    fn local_queues_steal_and_reclaim_disabled_cpu_work() {
        let mut s=Mtss::<4,8,8,16>::new(MtssConfig::new(CpuId::new(0)));
        // Boot enqueues on CPU0 before physical APs come online.
        for n in 1..=3 {
            let p=TaskId::new(n);let t=ThreadId::new(n);
            s.create_task(p,None,AddressSpaceId::new(n),Priority::NORMAL).unwrap();
            s.create_thread(p,t,Priority::NORMAL).unwrap();
            s.enqueue_thread(t).unwrap();
        }
        s.set_executor_mask(0b111);
        let a=s.pick_next_on(1).unwrap().unwrap().next;
        s.reserve_current_on(1,a).unwrap();
        let b=s.pick_next_on(2).unwrap().unwrap().next;
        s.reserve_current_on(2,b).unwrap();
        assert_ne!(a,b);
        assert_eq!(s.work_steals(),2);
        s.resume_reserved_on(1,a).unwrap();
        s.requeue_current().unwrap();
        s.resume_reserved_on(2,b).unwrap();
        s.requeue_current().unwrap();
        s.set_executor_mask(1);
        let mut seen=[false;4];
        for _ in 0..3 {
            let t=s.pick_next_on(0).unwrap().unwrap().next;
            assert!(!seen[t.raw() as usize]);seen[t.raw() as usize]=true;
            s.exit_thread(t).unwrap();
        }
        assert!(s.pick_next_on(0).unwrap().is_none());
    }

    #[test]
    fn sparse_executor_iteration_wraps_without_visiting_offline_slots(){
        let mut mask=CpuSet::EMPTY;
        for cpu in [0,3,65,255] { mask.insert(cpu); }
        assert!(mask.iter().eq([0,3,65,255]));
        assert!(mask.iter_from(64).eq([65,255,0,3]));
        assert!(CpuSet::EMPTY.iter().next().is_none());
    }

    #[test]
    fn local_fifo_reuses_pool_slots_and_preserves_order(){
        let mut s=Mtss::<2,8,8,16>::new(MtssConfig::new(CpuId::new(0)));
        let task=TaskId::new(1);
        s.create_task(task,None,AddressSpaceId::new(1),Priority::NORMAL).unwrap();
        for id in 1..=4{
            let t=ThreadId::new(id);
            s.create_thread(task,t,Priority::NORMAL).unwrap();
            s.enqueue_thread(t).unwrap();
        }
        assert_eq!(s.runnable_count(),4);
        for id in [1,2,3,4,1,2,3,4]{
            assert_eq!(s.pick_local_on(0).unwrap().unwrap().next,ThreadId::new(id));
            s.requeue_current().unwrap();
        }
        assert_eq!(s.queued_on(0),4);
    }

    #[test]
    fn local_pass_preserves_warm_executor_before_stealing() {
        let mut s=Mtss::<2,8,8,16>::new(MtssConfig::new(CpuId::new(0)));
        s.set_executor_mask(3);
        let task=TaskId::new(1);
        let t=ThreadId::new(1);
        s.create_task(task,None,AddressSpaceId::new(1),Priority::NORMAL).unwrap();
        s.create_thread(task,t,Priority::NORMAL).unwrap();
        s.enqueue_thread(t).unwrap();
        assert!(s.pick_local_on(1).unwrap().is_none());
        assert_eq!(s.pick_local_on(0).unwrap().unwrap().next,t);
        s.requeue_current().unwrap();
        assert!(s.pick_local_on(1).unwrap().is_none());
        assert_eq!(s.pick_local_on(0).unwrap().unwrap().next,t);
        assert_eq!(s.work_steals(),0);
    }

    #[test]
    fn affinity_and_node_local_stealing(){
        let mut s=Mtss::<2,8,8,16>::new(MtssConfig::new(CpuId::new(0)));
        let mut cpus=CpuSet::BSP;cpus.insert(1);cpus.insert(128);cpus.insert(255);
        s.set_executor_set(cpus);s.set_cpu_node(128,1);s.set_cpu_node(255,1);
        let task=TaskId::new(1);
        s.create_task(task,None,AddressSpaceId::new(1),Priority::NORMAL).unwrap();
        for i in 1..=3{s.create_thread(task,ThreadId::new(i),Priority::NORMAL).unwrap();}
        let mut pin=CpuSet::EMPTY;pin.insert(255);
        s.set_thread_affinity(ThreadId::new(1),pin).unwrap();
        s.enqueue_thread(ThreadId::new(1)).unwrap();
        assert!(s.pick_next_on(0).unwrap().is_none());
        assert_eq!(s.pick_next_on(255).unwrap().unwrap().next,ThreadId::new(1));
        s.requeue_current().unwrap();
        s.set_executor_set(CpuSet::BSP);
        assert!(s.pick_next_on(0).unwrap().is_none());
        s.set_executor_set(cpus);
        assert_eq!(s.pick_next_on(255).unwrap().unwrap().next,ThreadId::new(1));
        s.exit_thread(ThreadId::new(1)).unwrap();
        s.enqueue_thread(ThreadId::new(2)).unwrap();
        s.enqueue_thread(ThreadId::new(3)).unwrap();
        // Both queues are on node zero initially; put thread 3 on node 1
        // without restricting its eligibility to steal after widening.
        let mut node1=CpuSet::EMPTY;node1.insert(128);
        s.set_thread_affinity(ThreadId::new(3),node1).unwrap();
        s.set_thread_affinity(ThreadId::new(3),CpuSet::ALL).unwrap();
        assert_eq!(s.pick_next_on(255).unwrap().unwrap().next,ThreadId::new(3));
    }

    #[test]
    fn remote_numa_steal_is_counted_only_when_crossing_domains(){
        let mut s=Mtss::<2,8,8,16>::new(MtssConfig::new(CpuId::new(0)));
        let mut cpus=CpuSet::BSP;cpus.insert(1);
        s.set_executor_set(cpus);s.set_cpu_node(1,7);
        let task=TaskId::new(1);let tid=ThreadId::new(1);
        s.create_task(task,None,AddressSpaceId::new(1),Priority::NORMAL).unwrap();
        s.create_thread(task,tid,Priority::NORMAL).unwrap();
        let mut pin=CpuSet::EMPTY;pin.insert(1);
        s.set_thread_affinity(tid,pin).unwrap();
        s.enqueue_thread(tid).unwrap();
        s.set_thread_affinity(tid,cpus).unwrap();
        assert_eq!(s.pick_next_on(0).unwrap().unwrap().next,tid);
        assert_eq!(s.work_steals(),1);
        assert_eq!(s.remote_work_steals(),1);
    }

    #[test]
    fn all_256_executors_reserve_distinct_threads_and_reclaim() {
        let mut scheduler=Mtss::<2,256,256,256>::new(MtssConfig::new(CpuId::new(0)));
        let mut mask=CpuSet::EMPTY;
        for cpu in 0..MAX_EXECUTORS { assert!(mask.insert(cpu)); }
        assert_eq!(mask.count(),256);
        assert!(!mask.insert(256));
        assert!(!mask.contains(256));
        scheduler.set_executor_set(mask);
        let task=TaskId::new(1);
        scheduler.create_task(task,None,AddressSpaceId::new(1),Priority::NORMAL).unwrap();
        for cpu in 0..MAX_EXECUTORS {
            let tid=ThreadId::new((cpu+1) as u64);
            scheduler.create_thread(task,tid,Priority::NORMAL).unwrap();
            scheduler.enqueue_thread(tid).unwrap();
        }
        for cpu in 0..MAX_EXECUTORS {
            let tid=scheduler.pick_next_on(cpu).unwrap().unwrap().next;
            assert_eq!(tid.raw(),(cpu+1) as u64);
            scheduler.reserve_current_on(cpu,tid).unwrap();
        }
        for cpu in (0..MAX_EXECUTORS).rev() {
            let tid=scheduler.reserved_on(cpu).unwrap();
            scheduler.resume_reserved_on(cpu,tid).unwrap();
            scheduler.requeue_current().unwrap();
        }
        scheduler.set_executor_set(CpuSet::BSP);
        let mut seen=[false;MAX_EXECUTORS];
        for _ in 0..MAX_EXECUTORS {
            let tid=scheduler.pick_next().unwrap().unwrap().next;
            let slot=tid.raw() as usize-1;
            assert!(!seen[slot]);seen[slot]=true;
            scheduler.exit_thread(tid).unwrap();
        }
        assert!(seen.iter().all(|v|*v));
        assert!(scheduler.pick_next().unwrap().is_none());
    }

    #[test]
    fn two_running_reservations_complete_and_cancel_independently() {
        let mut s=Mtss::<4,8,8,16>::new(MtssConfig::new(CpuId::new(0)));
        for n in 1..=2 {
            let p=TaskId::new(n);let t=ThreadId::new(n);
            s.create_task(p,None,AddressSpaceId::new(n),Priority::NORMAL).unwrap();
            s.create_thread(p,t,Priority::NORMAL).unwrap();
            s.enqueue_thread(t).unwrap();
        }
        let a=s.pick_next().unwrap().unwrap().next;
        s.reserve_current_on(0,a).unwrap();
        let b=s.pick_next().unwrap().unwrap().next;
        assert_ne!(a,b);
        assert!(s.reserve_current_on(0,b).is_err());
        s.reserve_current_on(1,b).unwrap();
        assert_eq!(s.reserved_on(0),Some(a));
        assert_eq!(s.reserved_on(1),Some(b));
        assert!(s.pick_next().unwrap().is_none());
        s.resume_reserved_on(1,b).unwrap();
        s.charge_current_slice().unwrap();
        s.requeue_current().unwrap();
        s.exit_thread(a).unwrap();
        assert_eq!(s.reserved_on(0),None);
        assert!(s.resume_reserved_on(0,a).is_err());
        assert_eq!(s.pick_next().unwrap().unwrap().next,b);
    }
}
