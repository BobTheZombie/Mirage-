//! Console session, foreground process group and termios syscall mechanics.
use super::*;
use tty_line::{InputAction, Termios};

const SIGTTIN: u8 = 21;
const SIGTTOU: u8 = 22;

impl<const MAX_PROC: usize, const MSG_DEPTH: usize> Kernel<MAX_PROC, MSG_DEPTH> {
    // Only the supervisor-authorized console launch creates a controlling
    // session. Keep the boot dispatcher and PID1 out of shell signal groups.
    pub(super) fn attach_terminal(&mut self, owner: ProcessId, shell: bool) -> KernelResult<()> {
        let i = self.locate_process(owner)?;
        let pcb = self.process_table[i]
            .as_mut()
            .ok_or(KernelError::UnknownProcess)?;
        pcb.set_session(SessionId::new(owner.raw()));
        pcb.set_process_group(ProcessGroupId::new(owner.raw()));
        self.terminal_owner = Some(owner);
        self.terminal_job_group = Some(pcb.process_group);
        self.terminal_spawn_group = None;
        self.terminal_line = tty_line::TerminalLine::new();
        if shell {
            self.terminal_line.configure(Termios::cooked());
        }
        Ok(())
    }

    pub(super) fn terminal_exit(&mut self, pid: ProcessId) {
        if self.terminal_owner == Some(pid) {
            // Hang up the foreground group on controlling session leader exit.
            // The ordinary orphan transition sends SIGCONT where required.
            self.signal_terminal_group(1, Some(pid));
            self.terminal_owner = None;
            self.terminal_job_group = None;
            self.terminal_spawn_group = None;
            self.terminal_line = tty_line::TerminalLine::new();
            #[cfg(feature = "hw-framebuffer")]
            crate::arch::x86_64::framebuffer_console::release_terminal();
        } else if let Some(group) = self.terminal_spawn_group {
            // Preserve automatic handback only for native single-child Spawn.
            // A shell managing process groups explicitly uses tcsetpgrp.
            if !self.process_table.iter().flatten().any(|p| {
                p.pid != pid && p.process_group == group && p.state != ProcessState::Zombie
            }) {
                self.terminal_job_group =
                    self.terminal_owner.map(|id| ProcessGroupId::new(id.raw()));
                self.terminal_spawn_group = None;
            }
        }
    }

    pub(super) fn terminal_session(&self, pid: ProcessId) -> bool {
        self.locate_process(pid)
            .ok()
            .and_then(|i| self.process_table[i].as_ref())
            .is_some_and(|p| {
                self.terminal_owner
                    .is_some_and(|owner| p.session.raw() == owner.raw())
            })
    }
    pub(super) fn terminal_can_read(&self, pid: ProcessId) -> bool {
        self.terminal_session(pid)
            && self
                .locate_process(pid)
                .ok()
                .and_then(|i| self.process_table[i].as_ref())
                .is_some_and(|p| Some(p.process_group) == self.terminal_job_group)
    }
    fn signal_terminal_group(&mut self, signal: u8, exclude: Option<ProcessId>) {
        for i in 0..MAX_PROC {
            if let Some(p) = self.process_table[i].as_ref() {
                let pid = p.pid;
                if Some(pid) != exclude
                    && p.state != ProcessState::Zombie
                    && self.terminal_can_read(pid)
                {
                    let _ = self.queue_signal(pid, signal);
                }
            }
        }
    }

    fn background_terminal_signal(&mut self, ctx: SyscallContext, sig: u8) -> KernelResult<()> {
        if !self.terminal_session(ctx.caller) {
            return Err(KernelError::Filesystem(VfsError::Io));
        }
        let caller = self.process_table[self.locate_process(ctx.caller)?]
            .as_ref()
            .ok_or(KernelError::UnknownProcess)?;
        let (group, session, handler) = (
            caller.process_group,
            caller.session,
            caller.signal_actions[sig as usize].handler,
        );
        let blocked = ctx
            .thread
            .and_then(|id| self.locate_thread(id).ok())
            .and_then(|i| self.thread_table[i].as_ref())
            .is_some_and(|t| t.signal_mask.contains(sig));
        if blocked || handler == 1 {
            return if sig == SIGTTOU {
                Ok(())
            } else {
                Err(KernelError::Filesystem(VfsError::Io))
            };
        }
        if self.group_orphaned(session, group) {
            return Err(KernelError::Filesystem(VfsError::Io));
        }
        for i in 0..MAX_PROC {
            if let Some(p) = self.process_table[i].as_ref() {
                if p.session == session
                    && p.process_group == group
                    && p.state != ProcessState::Zombie
                    && !(handler == 0 && p.pid == ctx.caller)
                {
                    let _ = self.queue_signal(p.pid, sig);
                }
            }
        }
        if handler == 0 {
            // The syscall has made no progress yet. Suspend before returning
            // the retry result so a background reader cannot busy-loop.
            self.stop_job(ctx.caller, sig)?;
            Err(KernelError::RestartTerminal)
        } else {
            Err(KernelError::Interrupted)
        }
    }

    pub(super) fn terminal_ioctl(
        &mut self,
        ctx: SyscallContext,
        object: DescriptorObject,
    ) -> KernelResult<u64> {
        if !matches!(object, DescriptorObject::Console(_)) || !self.terminal_session(ctx.caller) {
            return Err(KernelError::NotTerminal);
        }
        let request = ctx.arg(1);
        let arg = ctx.arg(2);
        if matches!(request, 0x5402..=0x5404 | 0x5409 | 0x540b | 0x5410)
            && !self.terminal_can_read(ctx.caller)
        {
            self.background_terminal_signal(ctx, SIGTTOU)?;
        }
        match request {
            0x5401 => write_user_value(arg, self.terminal_line.settings)?,
            // Writes are synchronous. TCSADRAIN has no pending output.
            0x5402..=0x5404 => {
                let settings = read_user_value::<Termios>(arg)?;
                if !settings.supported() {
                    return Err(KernelError::InvalidArgument);
                }
                if request == 0x5404 {
                    self.flush_terminal_input();
                }
                self.terminal_line.configure(settings);
            }
            0x5409 if arg == 1 => {} // tcdrain
            0x540b if arg <= 2 => {
                if arg != 1 {
                    self.flush_terminal_input();
                }
            }
            0x540f => write_user_value(
                arg,
                self.terminal_job_group
                    .ok_or(KernelError::NotTerminal)?
                    .raw() as i32,
            )?,
            0x5410 => {
                let pgid = read_user_value::<i32>(arg)?;
                if pgid <= 0 {
                    return Err(KernelError::InvalidArgument);
                }
                let group = ProcessGroupId::new(pgid as u64);
                if !self.process_table.iter().flatten().any(|p| {
                    p.process_group == group
                        && self.terminal_session(p.pid)
                        && p.state != ProcessState::Zombie
                }) {
                    return Err(KernelError::OperationNotPermitted);
                }
                self.terminal_job_group = Some(group);
                self.terminal_spawn_group = None;
            }
            0x5429 => write_user_value(
                arg,
                self.terminal_owner.ok_or(KernelError::NotTerminal)?.raw() as i32,
            )?,
            _ => return Err(KernelError::InvalidArgument),
        }
        Ok(0)
    }

    fn flush_terminal_input(&mut self) {
        self.terminal_line.flush();
        let mut discard = [0; 256];
        input::read_terminal_input(&mut discard);
    }

    pub(super) fn terminal_output(&self, data: &[u8]) {
        if self.terminal_line.paused() {
            return;
        }
        #[cfg(feature = "hw-framebuffer")]
        crate::arch::x86_64::framebuffer_console::write_terminal(data);
        let term = &self.terminal_line.settings;
        x86_64::uart16550::write_terminal_bytes(
            data,
            term.crlf(),
            term.oflag & tty_line::OPOST != 0,
        );
    }
    fn echo_character(&self, c: u8) {
        if self.terminal_line.echo_control(c) {
            self.terminal_output(&[b'^', c ^ 0x40]);
        } else {
            self.terminal_output(&[c]);
        }
    }

    pub(super) fn pump_terminal_input(&mut self, now: u128) {
        if self.terminal_owner.is_none() {
            return;
        }
        // Bound each dispatch and process control keys even behind complete
        // records. Never call back into the kernel in interrupt context.
        let mut bytes = [0; 256];
        let n = input::read_terminal_input(&mut bytes);
        for &byte in &bytes[..n] {
            match self.terminal_line.push(byte, now) {
                InputAction::Echo(c) => self.echo_character(c),
                InputAction::Erase(n) => {
                    for _ in 0..n {
                        self.terminal_output(b"\x08 \x08");
                    }
                }
                InputAction::Signal(s) => {
                    if self.terminal_line.settings.lflag & tty_line::ECHO != 0 {
                        self.echo_character(byte);
                    }
                    self.signal_terminal_group(s, None);
                }
                InputAction::None => {}
            }
        }
    }

    pub(super) fn terminal_read(
        &mut self,
        ctx: SyscallContext,
        description: FileDescriptionId,
        buffer: &mut [u8],
    ) -> KernelResult<u64> {
        if buffer.is_empty() {
            return Ok(0);
        }
        if !self.terminal_can_read(ctx.caller) {
            self.background_terminal_signal(ctx, SIGTTIN)?;
        }
        let now = KERNEL_TIME.now().as_nanos();
        self.pump_terminal_input(now);
        let mut started = now;
        if let Some(tid) = ctx.thread {
            let ti = self.locate_thread(tid)?;
            let t = self.thread_table[ti]
                .as_mut()
                .ok_or(KernelError::UnknownThread)?;
            if let Some((id, generation, time)) = t.tty_retry.take() {
                if description.raw() == id
                    && self.open_files.generation(description).ok() == Some(generation)
                {
                    started = time;
                }
            }
            let mask = t.signal_mask;
            let p = self.process_table[self.locate_process(ctx.caller)?]
                .as_ref()
                .ok_or(KernelError::UnknownProcess)?;
            if p.pending_signals
                .any_unmasked(mask, |sig| matches!(sig, 2 | 3 | 20))
            {
                return Err(KernelError::Interrupted);
            }
        }
        let waitable = ctx.arg(3) == 1;
        let nonblock = self
            .open_files
            .status_flags(description)
            .map_err(map_file_table_error)? as u64
            & O_NONBLOCK_RAW
            != 0;
        let read = if self.terminal_line.canonical() {
            self.terminal_line.read(buffer)
        } else {
            self.terminal_line
                .raw_read(buffer, now, started, nonblock || !waitable)
        };
        match read {
            Some(n) => Ok(n as u64),
            None if waitable || nonblock => Err(KernelError::MessageQueueEmpty),
            None => Ok(0), // legacy Terminator polling
        }
    }

    pub(super) fn check_terminal_write(&mut self, ctx: SyscallContext) -> KernelResult<()> {
        if self.terminal_line.settings.lflag & tty_line::TOSTOP != 0
            && !self.terminal_can_read(ctx.caller)
        {
            self.background_terminal_signal(ctx, SIGTTOU)?;
        }
        if self.terminal_line.paused() {
            return Err(KernelError::MessageQueueEmpty);
        }
        Ok(())
    }
}

#[cfg(all(test, not(feature = "qfs-std")))]
mod tests {
    use super::*;
    type Machine = Kernel<16, 4>;

    fn context(k: &Machine, pid: ProcessId, args: [u64; 6]) -> SyscallContext {
        SyscallContext::new(pid, k.first_thread_for_process(pid), args)
    }

    fn jobs() -> (Machine, ProcessId, ProcessId) {
        let mut k = Machine::new();
        k.bootstrap();
        let shell = k.spawn_initial_process(Credentials::system()).unwrap();
        k.attach_terminal(shell, true).unwrap();
        let job = k
            .spawn_child_process(shell, 1, ProcessPriority::Normal, Credentials::system())
            .unwrap();
        k.syscall_setpgid(context(&k, shell, [job.raw(), 0, 0, 0, 0, 0]))
            .unwrap();
        assert!(k.terminal_can_read(shell) && !k.terminal_can_read(job));
        (k, shell, job)
    }

    fn foreground(k: &mut Machine, caller: ProcessId, job: ProcessId) -> KernelResult<u64> {
        let id = job.raw() as i32;
        let ctx = context(k, caller, [0, 0x5410, &id as *const _ as u64, 0, 0, 0]);
        k.terminal_ioctl(ctx, DescriptorObject::Console(ConsoleDescriptor::Stdin))
    }

    #[test]
    fn tty_background_jobs_stop_and_shell_can_reclaim_with_blocked_sigttou() {
        let (mut k, shell, job) = jobs();
        let job_index = k.locate_process(job).unwrap();
        let ctx = context(&k, job, [0; 6]);
        assert!(matches!(
            k.background_terminal_signal(ctx, SIGTTIN),
            Err(KernelError::RestartTerminal)
        ));
        assert_eq!(
            k.process_table[job_index].unwrap().stop_report,
            Some(SIGTTIN)
        );
        assert!(matches!(foreground(&mut k, shell, job), Ok(0)));
        k.queue_signal(job, 18).unwrap();
        assert!(k.terminal_can_read(job));
        assert!(!k.process_table[job_index].unwrap().job_stopped);
        assert!(k.process_table[job_index].unwrap().continue_report);
        // A background shell which is itself orphaned gets EIO unless it
        // masks or ignores SIGTTOU while changing the foreground group.
        assert!(matches!(
            foreground(&mut k, shell, shell),
            Err(KernelError::Filesystem(VfsError::Io))
        ));
        let shell_thread = k
            .locate_thread(k.first_thread_for_process(shell).unwrap())
            .unwrap();
        k.thread_table[shell_thread]
            .as_mut()
            .unwrap()
            .signal_mask
            .insert(SIGTTOU);
        foreground(&mut k, shell, shell).unwrap();
        assert!(k.terminal_can_read(shell));
        assert!(matches!(
            foreground(&mut k, job, job),
            Err(KernelError::RestartTerminal)
        ));
        assert_eq!(
            k.process_table[job_index].unwrap().stop_report,
            Some(SIGTTOU)
        );
    }

    #[test]
    fn tty_checks_session_group_membership_and_stop_dispositions() {
        let (mut k, shell, job) = jobs();
        let ctx = context(&k, job, [0; 6]);
        let pi = k.locate_process(job).unwrap();
        k.process_table[pi].as_mut().unwrap().signal_actions[SIGTTIN as usize].handler = 1;
        assert!(matches!(
            k.background_terminal_signal(ctx, SIGTTIN),
            Err(KernelError::Filesystem(VfsError::Io))
        ));
        k.check_terminal_write(ctx).unwrap();
        k.terminal_line.settings.lflag |= tty_line::TOSTOP;
        k.process_table[pi].as_mut().unwrap().signal_actions[SIGTTOU as usize].handler = 1;
        k.check_terminal_write(ctx).unwrap();
        assert!(!k.process_table[pi].unwrap().job_stopped);
        let other = k
            .spawn_child_process(shell, 2, ProcessPriority::Normal, Credentials::system())
            .unwrap();
        k.syscall_setsid(context(&k, other, [0; 6])).unwrap();
        assert!(matches!(
            foreground(&mut k, shell, other),
            Err(KernelError::OperationNotPermitted)
        ));
        assert!(matches!(
            foreground(&mut k, other, job),
            Err(KernelError::NotTerminal)
        ));
        assert!(matches!(
            k.syscall_setpgid(context(&k, shell, [job.raw(), other.raw(), 0, 0, 0, 0])),
            Err(KernelError::OperationNotPermitted)
        ));
    }
}
