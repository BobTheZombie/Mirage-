//! Each executor selects and requeues locally. A trapped thread transfers
//! its saved image to the service owner, leaving ready peers runnable. Only
//! lifecycle, shared address spaces and expired deadlines require recall.
use super::*;
use crate::arch::x86_64::{self, DispatchIdentity};
use crate::kernel::{input, sync::SpinLock, syscall::SyscallNumber};
use mirage_mtss::run_queue::RunQueue;

// Reuse the dispatch mailbox ownership word so an AP cannot also accept an
// asynchronous QFS job. Values 1..=3 belong to single remote dispatch.
const PUBLISHED: u64 = 4;
const RUNNING: u64 = 5;
pub(crate) const DEPTH: usize = 8;

#[derive(Clone, Copy)]
struct Job {
    work: DispatchWork,
    outcome: Option<ThreadRunOutcome>,
}

#[repr(align(64))]
struct Executor {
    queue: SpinLock<RunQueue<Job, DEPTH>>,
    switches: AtomicU64,
    requests: AtomicU64,
    serviced: AtomicU64,
}

static CPUS: [Executor; MAX_CORES] = [const {
    Executor {
        queue: SpinLock::new(RunQueue::new()),
        switches: AtomicU64::new(0),
        requests: AtomicU64::new(0),
        serviced: AtomicU64::new(0),
    }
}; MAX_CORES];
static RECALL: AtomicBool = AtomicBool::new(false);

pub(crate) fn serviced(cpu: usize) -> u64 {
    CPUS[cpu].serviced.load(Ordering::Relaxed)
}

pub(crate) fn local_switches(cpu: usize) -> u64 {
    CPUS[cpu].switches.load(Ordering::Relaxed)
}

pub(super) fn published(cpu: usize) -> bool {
    DISPATCH[cpu].state.load(Ordering::SeqCst) == PUBLISHED
}

pub(crate) fn admit(
    cpu: usize,
    thread: ThreadId,
    process: ProcessId,
    root: u64,
    context: CpuContext,
    fpu: FpuState,
    identity: DispatchIdentity,
) {
    assert_eq!(DISPATCH[cpu].state.load(Ordering::Acquire), 0);
    CPUS[cpu]
        .queue
        .lock()
        .enqueue(Job {
            work: DispatchWork {
                thread: thread.raw(),
                process: process.raw(),
                root,
                context,
                fpu,
                identity: Some(identity),
                elapsed_ns: 0,
                quanta: 0,
                preemptions: 0,
            },
            outcome: None,
        })
        .expect("MTSS executor admission exceeded capacity");
}

fn parked(job: &Job) -> bool {
    matches!(
        job.outcome,
        Some(ThreadRunOutcome::Syscall(_) | ThreadRunOutcome::UserEntryInvalid)
    )
}

/// The executor owns the dequeued register image until it publishes it again.
/// No lock, kernel borrow or remote completion check spans user execution.
fn rotate(cpu: usize, previous: &mut Option<u64>) -> bool {
    let executor = &CPUS[cpu];
    let mut job = {
        let mut queue = executor.queue.lock();
        let Some(next) = queue.take_first(|job| !parked(job)) else {
            // Serialize the empty check and idle publication with a concurrent
            // service reply. The last reply must not miss a sleeping executor.
            if cpu != 0 {
                DISPATCH[cpu].state.store(0, Ordering::Release);
            }
            return false;
        };
        next
    };
    let mut outcome = execute_work(cpu, &mut job.work, 1);
    if let ThreadRunOutcome::Syscall(trap) = outcome {
        if job.work.process != 1
            && trap.thread.raw() == job.work.thread
            && trap.number == SyscallNumber::Yield.raw()
        {
            job.work.context.write_syscall_result(0);
            outcome = ThreadRunOutcome::TimeSliceComplete;
        }
    }
    if outcome != ThreadRunOutcome::UserEntryInvalid {
        if let Some(old) = *previous {
            if old != job.work.thread {
                executor.switches.fetch_add(1, Ordering::Relaxed);
            } else {
                LOCAL_CONTINUATIONS.fetch_add(1, Ordering::Relaxed);
            }
        }
        *previous = Some(job.work.thread);
    }
    job.outcome = Some(outcome);
    let mut queue = executor.queue.lock();
    queue.requeue(job).expect("dequeued image owns one slot");
    if parked(&job) {
        executor.requests.fetch_add(1, Ordering::Release);
    }
    true
}

pub(super) fn run(cpu: usize) {
    let state = &DISPATCH[cpu].state;
    assert_eq!(state.swap(RUNNING, Ordering::AcqRel), PUBLISHED);
    flush_pending_tlb(cpu);
    let mut previous = None;
    loop {
        if !rotate(cpu, &mut previous) {
            return;
        }
        if RECALL.load(Ordering::Acquire) {
            // execute_work restored the shared CR3 and released its claim.
            state.store(0, Ordering::Release);
            return;
        }
    }
}

pub(crate) enum Event {
    Tick,
    Request(ProcessId, u64, x86_64::SyscallTrap),
}

/// Only the BSP services traps. The image is absent from the queue while its
/// owner accesses user memory. A deferred trap remains parked until recall.
fn service_one(cpu: usize, service: &mut impl FnMut(Event) -> Option<u64>) -> bool {
    let executor = &CPUS[cpu];
    let mut job = executor
        .queue
        .lock()
        .take_first(parked)
        .expect("published trap");
    let answer = match job.outcome {
        Some(ThreadRunOutcome::Syscall(trap)) if trap.thread.raw() == job.work.thread => service(
            Event::Request(ProcessId::new(job.work.process), job.work.root, trap),
        ),
        _ => None,
    };
    if let Some(result) = answer {
        job.work.context.write_syscall_result(result);
        job.outcome = Some(ThreadRunOutcome::TimeSliceComplete);
        executor.serviced.fetch_add(1, Ordering::Relaxed);
    }
    let mut queue = executor.queue.lock();
    queue.requeue(job).expect("reply owns the parked slot");
    executor.requests.fetch_sub(1, Ordering::Relaxed);
    if answer.is_none() {
        return false;
    }
    if cpu != 0
        && DISPATCH[cpu]
            .state
            .compare_exchange(0, PUBLISHED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    {
        drop(queue);
        wake_executor(cpu);
    }
    true
}

pub(crate) fn execute(
    mask: CpuSet,
    input_epoch: u64,
    mut service: impl FnMut(Event) -> Option<u64>,
) {
    assert!(!mask.is_empty() && mask.is_subset(executor_mask()));
    assert!(paging::switch_address_space(0).is_some());
    let ticket = begin_tlb_shootdown();
    RECALL.store(false, Ordering::Release);
    let mut last_tick = x86_64::timer_ticks();
    let mut no_tick = 0u32;
    BATCHES.fetch_add(1, Ordering::Relaxed);
    if mask.count() == 1 {
        SINGLETONS.fetch_add(1, Ordering::Relaxed);
    }
    for cpu in 0..MAX_CORES {
        if mask.contains(cpu) {
            let state = if cpu == 0 { RUNNING } else { PUBLISHED };
            assert_eq!(DISPATCH[cpu].state.swap(state, Ordering::SeqCst), 0);
            if cpu != 0 {
                wake_executor(cpu);
            }
        }
    }
    let mut previous = None;
    'dispatch: loop {
        let ran = mask.contains(0) && rotate(0, &mut previous);
        let mut replied = false;
        for cpu in 0..MAX_CORES {
            if mask.contains(cpu) && CPUS[cpu].requests.load(Ordering::Acquire) != 0 {
                if !service_one(cpu, &mut service) {
                    break 'dispatch;
                }
                replied = true;
            }
        }
        if input::terminal_input_epoch() != input_epoch {
            break;
        }
        let tick = x86_64::timer_ticks();
        if tick != last_tick {
            last_tick = tick;
            no_tick = 0;
            if service(Event::Tick).is_none() {
                break;
            }
        } else if ran || replied {
            // Fallback for cooperative bring-up without a reference IRQ.
            no_tick += 1;
            if no_tick >= 256 {
                break;
            }
        }
        if !ran && !replied {
            if tick != 0 && x86_64::interrupts::are_enabled() {
                x86_64::idle_halt();
            } else {
                core::hint::spin_loop();
            }
        }
    }
    RECALL.store(true, Ordering::Release);
    if mask.contains(0) {
        DISPATCH[0].state.store(0, Ordering::Release);
    }
    for cpu in 0..MAX_CORES {
        if mask.contains(cpu) {
            assert!(
                wait_until(|| DISPATCH[cpu].state.load(Ordering::Acquire) == 0),
                "executor failed to return its user root"
            );
            CPUS[cpu].requests.store(0, Ordering::Relaxed);
        }
    }
    assert_eq!(ACTIVE_COUNT.load(Ordering::Acquire), 0);
    finish_tlb_shootdown(ticket);
    let peak = PEAK_ACTIVE.load(Ordering::Relaxed);
    if peak > REPORTED_PEAK.load(Ordering::Relaxed) {
        REPORTED_PEAK.store(peak, Ordering::Relaxed);
        crate::kprintln!(
            "[MTSS-SMP] executor_mask={:#x} overlapping_dispatch_windows={}",
            mask,
            peak
        );
    }
}

/// Snapshot every completed hardware image before the first signal/syscall
/// handler can modify another saved frame. No queue guard crosses a callback.
pub(crate) fn save(
    cpu: usize,
    mut save: impl FnMut(ThreadId, ProcessId, CpuContext, FpuState, u128, u64),
) {
    assert_eq!(DISPATCH[cpu].state.load(Ordering::Acquire), 0);
    for offset in 0..DEPTH {
        let Some(job) = CPUS[cpu].queue.lock().get(offset).copied() else {
            break;
        };
        let Some(outcome) = job.outcome else {
            continue;
        };
        let w = job.work;
        account_dispatch(cpu, &w, outcome);
        let executed = outcome != ThreadRunOutcome::UserEntryInvalid;
        save(
            ThreadId::new(w.thread),
            ProcessId::new(w.process),
            w.context,
            w.fpu,
            if executed { w.elapsed_ns } else { 0 },
            if executed { w.quanta } else { 0 },
        );
    }
}

pub(crate) struct Completion {
    pub thread: ThreadId,
    pub process: ProcessId,
    pub root: u64,
    pub quanta: u64,
    pub preemptions: u64,
    pub outcome: Option<ThreadRunOutcome>,
}

pub(crate) fn take(cpu: usize) -> Option<Completion> {
    assert_eq!(DISPATCH[cpu].state.load(Ordering::Acquire), 0);
    let job = CPUS[cpu].queue.lock().next()?;
    Some(Completion {
        thread: ThreadId::new(job.work.thread),
        process: ProcessId::new(job.work.process),
        root: job.work.root,
        quanta: job.work.quanta,
        preemptions: job.work.preemptions,
        outcome: job.outcome,
    })
}
