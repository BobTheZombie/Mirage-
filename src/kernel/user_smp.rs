//! Shared-state side of independent userspace scheduling. Only this side
//! accesses the Kernel and the process registry. CPUs own runnable images,
//! including SIMD state, from publication to the next service boundary.
use super::*;
use mirage_mtss::mtss::CpuSet;
use x86_64::{paging, user_executor as executor};

impl<const P: usize, const M: usize> Kernel<P, M> {
    fn authorize_user_lease(&mut self, tid: MtssThreadId) -> bool {
        let thread = ThreadId::new(tid.raw());
        let Some(process) = self
            .locate_thread(thread)
            .ok()
            .and_then(|i| self.thread_table[i].as_ref())
            .map(|t| t.process)
        else {
            let _ = self.mtss_scheduler.exit_thread(tid);
            return false;
        };
        if let Err(reason) = self.security.enforce_isolation(process) {
            self.handle_isolation_fault(process, reason);
            return false;
        }
        if self.deliver_signal_checkpoint(process, thread).is_err() {
            self.handle_isolation_fault(process, IsolationError::PolicyViolation);
            return false;
        }
        self.mtss_scheduler.lease_owner(tid).is_some()
    }

    // Signal delivery to another member can revoke an earlier lease. Verify
    // all identities once more before exporting any contexts to a CPU.
    fn stage_user_lease(&mut self, cpu: usize, tid: MtssThreadId) -> bool {
        if self.mtss_scheduler.lease_owner(tid) != Some(cpu) {
            return false;
        }
        let thread = ThreadId::new(tid.raw());
        let Some(t) = self
            .locate_thread(thread)
            .ok()
            .and_then(|i| self.thread_table[i].as_ref())
        else {
            let _ = self.mtss_scheduler.exit_thread(tid);
            return false;
        };
        let pid = t.process;
        let Some(p) = self
            .locate_process(pid)
            .ok()
            .and_then(|i| self.process_table[i].as_ref())
        else {
            let _ = self.mtss_scheduler.exit_thread(tid);
            return false;
        };
        if p.state == ProcessState::Zombie || t.state == ThreadState::Terminated {
            let _ = self.mtss_scheduler.exit_thread(tid);
            return false;
        }
        if p.job_stopped || t.state == ThreadState::Blocked {
            let _ = self.mtss_scheduler.block_thread(tid);
            return false;
        }
        if p.address_space_root == 0 || t.context.privilege_mode != PrivilegeMode::User {
            self.handle_isolation_fault(pid, IsolationError::PolicyViolation);
            return false;
        }
        let identity = x86_64::DispatchIdentity {
            parent: p.parent.map(|v| v.raw()).unwrap_or(0),
            group: p.process_group.raw(),
            uid: p.credentials.uid,
            euid: p.credentials.euid,
            gid: p.credentials.gid,
        };
        executor::admit(
            cpu,
            thread,
            pid,
            p.address_space_root,
            t.context,
            t.fpu,
            identity,
        );
        true
    }

    fn restore_user_queue(&mut self, cpu: usize) {
        executor::save(cpu, |thread, process, context, fpu, elapsed, slices| {
            let ti = self.locate_thread(thread).expect("leased TCB");
            let pi = self.locate_process(process).expect("leased process");
            let t = self.thread_table[ti].as_mut().unwrap();
            assert_eq!(t.process, process);
            t.context = context;
            t.fpu = fpu;
            if slices != 0 {
                t.mark_running();
                t.accumulate_cpu_time(slices);
                let p = self.process_table[pi].as_mut().unwrap();
                p.user_time_ns = p.user_time_ns.saturating_add(elapsed);
                // finish_core_slice accounts for the final slice.
                p.cpu_time = p.cpu_time.saturating_add(u128::from(slices - 1));
                self.core_states[cpu].local_ticks =
                    self.core_states[cpu].local_ticks.saturating_add(slices - 1);
            }
        });
    }

    fn finish_user_lease(&mut self, cpu: usize, done: executor::Completion) {
        let tid = Self::mtss_thread_id(done.thread);
        if self.mtss_scheduler.lease_owner(tid) != Some(cpu) {
            // A previous completion already stopped, replaced or reaped it.
            return;
        }
        let Some(mut outcome) = done.outcome else {
            self.mtss_scheduler
                .return_lease(cpu, tid)
                .expect("queued lease");
            return;
        };
        let ti = self.locate_thread(done.thread).expect("leased TCB");
        let pi = self.locate_process(done.process).expect("leased process");
        let t = self.thread_table[ti].as_ref().unwrap();
        let p = self.process_table[pi].as_ref().unwrap();
        if t.process != done.process
            || p.state == ProcessState::Zombie
            || t.state == ThreadState::Terminated
        {
            let _ = self.mtss_scheduler.exit_thread(tid);
            return;
        }
        if p.job_stopped || t.state == ThreadState::Blocked {
            let _ = self.mtss_scheduler.block_thread(tid);
            return;
        }
        if p.address_space_root != done.root {
            self.thread_table[ti].as_mut().unwrap().mark_ready();
            self.mtss_scheduler
                .return_lease(cpu, tid)
                .expect("replaced root");
            return;
        }
        let scheduled = Self::schedule_record(done.thread, done.process, t.priority);
        self.core_states[cpu].start_thread(done.thread);
        if outcome != ThreadRunOutcome::UserEntryInvalid {
            self.mtss_scheduler
                .complete_lease(cpu, tid, done.quanta, done.preemptions)
                .expect("physical completion must match its MTSS lease");
            if paging::switch_address_space(done.root).is_none() {
                outcome = ThreadRunOutcome::UserEntryInvalid;
            }
        }
        self.finish_core_slice(cpu, scheduled, ti, pi, outcome, true);
        if self.mtss_scheduler.current() == Some(tid) {
            let state = self.thread_table[ti].as_ref().map(|t| t.state);
            match state {
                Some(ThreadState::Ready | ThreadState::Running) => {
                    self.mtss_scheduler
                        .requeue_current()
                        .expect("leased queue slot");
                }
                Some(ThreadState::Blocked) => {
                    let _ = self.mtss_scheduler.block_thread(tid);
                }
                _ => {
                    let _ = self.mtss_scheduler.exit_thread(tid);
                }
            }
        }
        assert!(paging::switch_address_space(0).is_some());
    }

    /// No other CPU can dereference a private root while its only thread
    /// is parked. Keep syscall policy, copyin and file tables on the BSP.
    /// Never run an operation here that can block a TCB, deliver a signal,
    /// change an identity, enter a worker dispatch or edit a user root.
    fn service_parked(
        &mut self,
        pid: ProcessId,
        root: u64,
        trap: x86_64::SyscallTrap,
    ) -> Option<u64> {
        use SyscallNumber::*;
        if pid.raw() == 1 {
            return None;
        }
        match SyscallNumber::from_raw(trap.number)? {
            Getcwd | GetGroups | GetPgid | ClockGettime | Uname | Sigdepth | SchedGetaffinity => {}
            Read | Write | Lseek | Pwrite64 | Fsync => {
                if !matches!(
                    self.fd_object(pid, trap.args[0] as usize),
                    Ok(DescriptorObject::Regular(_))
                ) {
                    return None;
                }
            }
            _ => return None,
        }
        let p = self.process_table[self.locate_process(pid).ok()?].as_ref()?;
        if p.thread_count != 1
            || p.address_space_root != root
            || p.job_stopped
            || self
                .process_table
                .iter()
                .flatten()
                .any(|other| other.pid != pid && other.address_space_root == root)
        {
            return None;
        }
        let t = self.thread_table[self.locate_thread(trap.thread).ok()?].as_ref()?;
        if t.process != pid || p.pending_signals.any_unmasked(t.signal_mask, |_| true) {
            return None;
        }
        paging::switch_address_space(root)?;
        let _timer = x86_64::SyscallServiceTimer::start();
        let ctx = SyscallContext::new(pid, Some(trap.thread), trap.args);
        let result = self
            .handle_syscall(trap.number, ctx)
            .unwrap_or_else(encode_syscall_error);
        assert!(paging::switch_address_space(0).is_some());
        Some(result)
    }

    fn user_service_due(&self) -> bool {
        if self.terminal_active() {
            input::poll_terminal_sources();
            if input::terminal_input_epoch() != self.terminal_input_epoch
                || x86_64::uart16550::console_input_pending()
            {
                return true;
            }
        }
        if self.mtss_scheduler.runnable_count() != 0 {
            return true;
        }
        let now = KERNEL_TIME.now().as_nanos();
        if self
            .timers
            .diagnostic_deadlines()
            .2
            .is_some_and(|d| now >= d)
            || self
                .futexes
                .diagnostic_deadlines()
                .1
                .is_some_and(|d| now >= d)
        {
            return true;
        }
        // Console input has its own IRQ epoch. Check pending timed reads and
        // device retries on the tick without recalling for an idle console.
        let mut pending = self.io_wait_slots;
        while let Some(i) = pending.pop_first() {
            let Some(t) = self.thread_table[i].as_ref() else {
                return true;
            };
            let Some(wait) = t.io_wait else {
                return true;
            };
            match self.fd_object(t.process, wait.fd) {
                Ok(DescriptorObject::Console(_)) if !wait.write => {
                    if !self.terminal_line.canonical()
                        && self
                            .terminal_line
                            .raw_ready(wait.bytes, now, wait.started_ns)
                    {
                        return true;
                    }
                }
                Ok(DescriptorObject::Device(_)) | Err(_) => return true,
                _ => {}
            }
        }
        #[cfg(feature = "qfs-mtss-workers")]
        if x86_64::owned_storage_active() != 0 {
            return true;
        }
        #[cfg(feature = "qfs-writeback")]
        if let RootFileSystem::Qfs(fs) = &self.root_fs {
            if fs.writeback_due(now) {
                return true;
            }
        }
        false
    }

    pub(super) fn run_user_queues(&mut self) -> bool {
        self.service_terminal_irq();
        self.service_io_waiters(false);
        #[cfg(feature = "qfs-mtss-workers")]
        self.service_storage_waiters();
        let available = x86_64::executor_mask();
        self.mtss_scheduler.set_executor_set(available);
        // A pending legacy selection has not executed. Return it for normal
        // affinity-aware admission instead of assigning it to an arbitrary AP.
        if self.pending_mtss_decision.take().is_some() {
            self.mtss_scheduler
                .requeue_current()
                .expect("pending MTSS selection");
        }
        let mut eligible = CpuSet::EMPTY;
        for cpu in 0..cpu::MAX_CORES {
            self.core_states[cpu].online = available.contains(cpu);
            if !available.contains(cpu) {
                continue;
            }
            #[cfg(feature = "qfs-async-writeback")]
            if x86_64::qfs_background_busy(cpu) {
                continue;
            }
            eligible.insert(cpu);
        }
        if self.mtss_scheduler.runnable_count() == 0 {
            return false;
        }

        let first = x86_64::next_dispatch_cpu();
        let mut leases = [[None; executor::DEPTH]; cpu::MAX_CORES];
        // Balance one layer at a time so local queues cannot hoard stealable
        // work while other executors are idle. Leave overflow in MTSS.
        'admit: for depth in 0..executor::DEPTH {
            let mut progress = false;
            for steal in [false, true] {
                for offset in 0..cpu::MAX_CORES {
                    if self.mtss_scheduler.runnable_count() == 0 {
                        break 'admit;
                    }
                    let cpu = (first + offset) % cpu::MAX_CORES;
                    if !eligible.contains(cpu) || leases[cpu][depth].is_some() {
                        continue;
                    }
                    let Some(tid) = self
                        .mtss_scheduler
                        .lease_ready_on(cpu, steal)
                        .expect("MTSS ready queue")
                    else {
                        continue;
                    };
                    progress = true;
                    if self.authorize_user_lease(tid) {
                        leases[cpu][depth] = Some(tid);
                    }
                }
            }
            if !progress {
                break;
            }
        }
        let mut active = CpuSet::EMPTY;
        for cpu in 0..cpu::MAX_CORES {
            if !eligible.contains(cpu) {
                continue;
            }
            for tid in leases[cpu].iter().flatten() {
                if self.stage_user_lease(cpu, *tid) {
                    active.insert(cpu);
                }
            }
            if active.contains(cpu) {
                self.core_states[cpu].set_kernel_stack_top(x86_64::kernel_stack_top(cpu));
            }
        }
        if active.is_empty() {
            return false;
        }

        executor::execute(active, self.terminal_input_epoch, |event| match event {
            executor::Event::Request(pid, root, trap) => self.service_parked(pid, root, trap),
            executor::Event::Tick => (!self.user_service_due()).then_some(0),
        });
        for cpu in 0..cpu::MAX_CORES {
            if active.contains(cpu) {
                self.restore_user_queue(cpu);
            }
        }
        // Restore every frame before servicing exec, wait, kill or any
        // other syscall that can revoke a sibling's lease.
        for cpu in 0..cpu::MAX_CORES {
            if !active.contains(cpu) {
                continue;
            }
            while let Some(done) = executor::take(cpu) {
                self.finish_user_lease(cpu, done);
            }
        }
        #[cfg(feature = "qfs-mtss-workers")]
        self.service_storage_waiters();
        #[cfg(feature = "nvme-msix")]
        x86_64::nvme::report_completion_irq();
        true
    }
}
