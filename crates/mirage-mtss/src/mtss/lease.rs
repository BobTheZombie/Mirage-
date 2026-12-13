//! Transfer runnable records to CPU-owned queues. The process registry stays
//! with the lifecycle owner. Dequeuing a record for transport is not execution.
use super::*;

impl<const T: usize, const H: usize, const R: usize, const E: usize> Mtss<T, H, R, E> {
    /// Lease an eligible Ready thread to one executor. All local queues get
    /// first refusal before any idle CPU steals surplus work.
    pub fn lease_ready_on(
        &mut self,
        cpu: usize,
        steal: bool,
    ) -> Result<Option<ThreadId>, MtssError> {
        if !self.cpu_mask.contains(cpu) {
            return Ok(None);
        }
        let Some(record) = self.dequeue_on(cpu, steal) else {
            return Ok(None);
        };
        let index = self
            .find_thread_index(record.thread)
            .ok_or(MtssError::InvalidThread)?;
        debug_assert_eq!(self.thread(record.thread)?.state, ThreadState::Ready);
        debug_assert_eq!(self.leases[index], None);
        self.leases[index] = Some(cpu as u8);
        self.lease_count += 1;
        Ok(Some(record.thread))
    }

    pub fn lease_owner(&self, thread: ThreadId) -> Option<usize> {
        let index = self.find_thread_index(thread)?;
        self.leases[index].map(usize::from)
    }

    pub(super) fn revoke_lease(&mut self, thread: ThreadId) {
        if let Some(i) = self.find_thread_index(thread) {
            if self.leases[i].take().is_some() {
                self.lease_count -= 1;
            }
        }
    }

    /// Return a queued thread that never entered userspace. Keep its queue
    /// place ahead of threads that already consumed a local slice.
    pub fn return_lease(&mut self, cpu: usize, thread: ThreadId) -> Result<(), MtssError> {
        if self.lease_owner(thread) != Some(cpu) {
            return Err(MtssError::InvalidThread);
        }
        let record = Self::schedule_record(self.thread(thread)?);
        let allowed = self.thread_affinity(thread)?;
        let dest = if self.cpu_mask.contains(cpu) && allowed.contains(cpu) {
            cpu
        } else {
            self.admission_cpu(allowed)
        };
        self.run_queues.enqueue(dest, record, allowed)?;
        self.revoke_lease(thread);
        Ok(())
    }

    /// Attach an actual executor completion for legacy lifecycle operations.
    /// An intervening exit/block/reap revokes the lease, so stale completions
    /// cannot restore a different thread after slot reuse.
    pub fn complete_lease(
        &mut self,
        cpu: usize,
        thread: ThreadId,
        slices: u64,
        preemptions: u64,
    ) -> Result<(), MtssError> {
        if self.current.is_some() {
            return Err(MtssError::AlreadyCurrent);
        }
        if slices == 0 || preemptions > slices || self.lease_owner(thread) != Some(cpu) {
            return Err(MtssError::InvalidThread);
        }
        self.current_cpu = cpu;
        self.dispatch(thread, LifecycleReason::Scheduled)?;
        self.revoke_lease(thread);
        let index = self
            .find_thread_index(thread)
            .ok_or(MtssError::InvalidThread)?;
        self.last_executor[index] = Some(cpu);
        self.thread_mut(thread)?.accumulate_cpu_time(slices);
        self.with_task_mut_for_thread(thread, |task| task.accumulate_cpu_time(slices))?;
        // dispatch() already charged the first switch.
        self.stats.context_switches = self.stats.context_switches.saturating_add(slices - 1);
        self.stats.preemptions = self.stats.preemptions.saturating_add(preemptions);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use self::std::{sync::mpsc, thread};
    use super::*;
    use crate::run_queue::RunQueue;

    fn scheduler() -> Mtss<1, 5, 4, 16> {
        let mut scheduler = Mtss::new(MtssConfig::new(CpuId::new(0)));
        scheduler.set_executor_mask(3);
        let task = TaskId::new(1);
        scheduler
            .create_task(task, None, AddressSpaceId::new(1), Priority::NORMAL)
            .unwrap();
        for id in 1..=4 {
            let tid = ThreadId::new(id);
            scheduler
                .create_thread(task, tid, Priority::NORMAL)
                .unwrap();
            scheduler.enqueue_thread(tid).unwrap();
        }
        scheduler
    }

    #[test]
    fn stalled_cpu_does_not_serialize_local_rotation_and_accounting() {
        let mut scheduler = scheduler();
        let mut queues = [RunQueue::<ThreadId, 2>::new(); 2];
        for (cpu, queue) in queues.iter_mut().enumerate() {
            for _ in 0..2 {
                let tid = scheduler.lease_ready_on(cpu, false).unwrap().unwrap();
                assert_eq!(scheduler.lease_owner(tid), Some(cpu));
                assert_eq!(scheduler.thread(tid).unwrap().state, ThreadState::Ready);
                assert!(scheduler.enqueue_thread(tid).is_err());
                queue.enqueue(tid).unwrap();
            }
        }
        assert_eq!(scheduler.stats().context_switches, 0);
        assert!(scheduler.lease_ready_on(0, true).unwrap().is_none());
        let [mut a, mut b] = queues;
        let (tx, rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let first = b.next().unwrap();
            rx.recv().unwrap();
            first
        });
        for _ in 0..32 {
            for id in [1, 3] {
                let next = a.next().unwrap();
                assert_eq!(next, ThreadId::new(id));
                a.requeue(next).unwrap();
            }
        }
        tx.send(()).unwrap();
        let tid = worker.join().unwrap();
        assert!(scheduler.complete_lease(0, tid, 1, 0).is_err());
        scheduler.complete_lease(1, tid, 1, 1).unwrap();
        scheduler.requeue_current().unwrap();
        while let Some(tid) = a.next() {
            scheduler.complete_lease(0, tid, 32, 16).unwrap();
            scheduler.requeue_current().unwrap();
        }
        scheduler.return_lease(1, ThreadId::new(4)).unwrap();
        assert_eq!(scheduler.stats().context_switches, 65);
        assert_eq!(scheduler.stats().preemptions, 33);
        assert_eq!(scheduler.runnable_count(), 4);
        assert_eq!(scheduler.lease_count, 0);
    }

    #[test]
    fn cancellation_affinity_and_queue_capacity_survive_handoff() {
        let mut scheduler = scheduler();
        let tid = scheduler.lease_ready_on(1, false).unwrap().unwrap();
        scheduler
            .create_thread(TaskId::new(1), ThreadId::new(5), Priority::NORMAL)
            .unwrap();
        assert_eq!(
            scheduler.enqueue_thread(ThreadId::new(5)),
            Err(MtssError::RunQueueFull)
        );
        scheduler.set_thread_affinity(tid, CpuSet::BSP).unwrap();
        scheduler.return_lease(1, tid).unwrap();
        assert_eq!(scheduler.queued_on(0), 3);
        assert!(scheduler.return_lease(1, tid).is_err());
        let tid = scheduler.lease_ready_on(1, true).unwrap().unwrap();
        scheduler.block_thread(tid).unwrap();
        assert!(scheduler.complete_lease(1, tid, 1, 0).is_err());
        scheduler.wake_thread(tid).unwrap();
        scheduler.lease_ready_on(0, true).unwrap().unwrap();
        scheduler.terminate_task(TaskId::new(1)).unwrap();
        assert_eq!(scheduler.lease_count, 0);
        assert_eq!(scheduler.runnable_count(), 0);
    }
}
