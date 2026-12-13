//! The interactive shell owns the job list. The kernel owns the controlling
//! session and arbitrates foreground access for each process group.
#[cfg(target_os = "none")]
use super::{abi, call2, error, out, syscall, terminal_group, Output};
#[cfg(target_os = "none")]
use core::fmt::Write;
use mirage_abi::termios::Termios;

const STAGES: usize = crate::MAX_STAGES;

#[derive(Clone, Copy)]
struct Job {
    group: isize,
    members: [isize; STAGES],
    stopped: [bool; STAGES],
    last: isize,
    status: i32,
    settings: Termios,
}

impl Job {
    fn new(pids: &[isize]) -> Self {
        let mut members = [0; STAGES];
        members[..pids.len()].copy_from_slice(pids);
        Self {
            group: pids[0],
            members,
            stopped: [false; STAGES],
            last: pids[pids.len() - 1],
            status: 1,
            settings: Termios::cooked(),
        }
    }

    fn done(&self) -> bool {
        self.members.iter().all(|&pid| pid == 0)
    }
    fn stopped(&self) -> bool {
        !self.done()
            && self
                .members
                .iter()
                .enumerate()
                .all(|(i, &pid)| pid == 0 || self.stopped[i])
    }

    fn record(&mut self, pid: isize, status: i32) {
        let Some(i) = self.members.iter().position(|&member| member == pid) else {
            return;
        };
        if status == 0xffff {
            self.stopped[i] = false;
        } else if status & 255 == 127 {
            self.stopped[i] = true;
        } else {
            self.members[i] = 0;
            if self.last == pid {
                self.status = if status & 127 == 0 {
                    (status >> 8) & 255
                } else {
                    128 + (status & 127)
                };
            }
        }
    }

    #[cfg(target_os = "none")]
    fn collect(&mut self, blocking: bool) {
        let flags = 2 | 8 | usize::from(!blocking); // WUNTRACED, WCONTINUED, WNOHANG
        while !self.done() && (!blocking || !self.stopped()) {
            let mut status = 0i32;
            let pid = unsafe {
                syscall::syscall3(
                    syscall::SYS_WAIT,
                    (-self.group) as usize,
                    &mut status as *mut _ as usize,
                    flags,
                )
            };
            if pid == 0 {
                break;
            }
            if pid < 0 {
                if syscall::read_retryable(pid) {
                    continue;
                }
                error("wait");
                self.members.fill(0);
                break;
            }
            self.record(pid, status);
        }
    }
}

#[cfg(target_os = "none")]
fn settings() -> Termios {
    let mut term = Termios::raw();
    unsafe {
        syscall::syscall3(
            abi::MIRAGE_SYSCALL_IOCTL as usize,
            0,
            0x5401,
            &mut term as *mut _ as usize,
        );
    }
    term
}

#[cfg(target_os = "none")]
fn configure(term: &Termios) -> bool {
    unsafe {
        syscall::syscall3(
            abi::MIRAGE_SYSCALL_IOCTL as usize,
            0,
            0x5402,
            term as *const _ as usize,
        ) == 0
    }
}

#[cfg(target_os = "none")]
pub(super) struct Jobs {
    slots: [Option<Job>; 8],
    shell: i32,
    editor: Termios,
}

#[cfg(target_os = "none")]
impl Jobs {
    pub(super) fn new() -> Self {
        Self {
            slots: [None; 8],
            shell: call2(abi::MIRAGE_SYSCALL_GETPGID, 0, 0) as i32,
            editor: settings(),
        }
    }

    pub(super) fn refresh(&mut self) {
        for slot in &mut self.slots {
            let Some(job) = slot else {
                continue;
            };
            job.collect(false);
            if job.done() {
                let _ = writeln!(Output, "[{}] done ({})", job.group, job.status);
                *slot = None;
            }
        }
    }

    // Save a slot even for a foreground command, since Ctrl-Z can stop it.
    pub(super) fn prepare(&self, background: bool) -> bool {
        if self.slots.iter().all(Option::is_some) {
            out("job table full\n");
            return false;
        }
        background || configure(&Termios::cooked())
    }

    pub(super) fn reclaim(&self) {
        if !terminal_group(self.shell) || !configure(&self.editor) {
            error("terminal");
        }
    }

    pub(super) fn launched(&mut self, pids: &[isize], background: bool) {
        let job = Job::new(pids);
        let Some(i) = self.slots.iter().position(Option::is_none) else {
            return;
        };
        self.slots[i] = Some(job);
        if background {
            let _ = writeln!(Output, "[{}] running", job.group);
        } else {
            self.wait(i);
        }
    }

    fn wait(&mut self, i: usize) {
        let Some(mut job) = self.slots[i].take() else {
            return;
        };
        job.collect(true);
        if job.stopped() {
            job.settings = settings();
        }
        self.reclaim();
        if job.stopped() {
            let _ = writeln!(Output, "[{}] stopped", job.group);
            self.slots[i] = Some(job);
        } else {
            let _ = writeln!(Output, "[exit {}]", job.status);
        }
    }

    pub(super) fn builtin(&mut self, cmd: &str, arg: &str) {
        if cmd == "jobs" {
            for job in self.slots.iter().flatten() {
                let _ = writeln!(
                    Output,
                    "[{}] {}",
                    job.group,
                    if job.stopped() { "stopped" } else { "running" }
                );
            }
            return;
        }
        let target = arg.trim_start_matches('%').parse::<isize>().ok();
        let Some(i) = self
            .slots
            .iter()
            .rposition(|s| s.is_some_and(|j| arg.is_empty() || Some(j.group) == target))
        else {
            out("no such job\n");
            return;
        };
        let job = self.slots[i].as_mut().unwrap();
        let foreground = cmd == "fg";
        if foreground && (!configure(&job.settings) || !terminal_group(job.group as i32)) {
            self.reclaim();
            error("fg");
            return;
        }
        if job.stopped.iter().any(|&s| s) {
            if call2(abi::MIRAGE_SYSCALL_KILL, (-job.group) as usize, 18) < 0 {
                if foreground {
                    self.reclaim();
                }
                error(cmd);
                return;
            }
            job.stopped.fill(false);
        }
        if foreground {
            self.wait(i);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipeline_tracks_each_stop_and_retains_last_exit_status() {
        let mut j = Job::new(&[12, 13, 14]);
        assert_eq!(j.group, 12);
        assert!(j.settings.supported());
        j.record(14, 7 << 8);
        j.record(13, (20 << 8) | 127);
        assert!(!j.stopped());
        j.record(12, (20 << 8) | 127);
        assert!(j.stopped());
        j.record(13, 0xffff);
        assert!(!j.stopped());
        j.record(13, 0);
        j.record(12, 2);
        assert!(j.done());
        assert_eq!(j.status, 7);
    }
}
