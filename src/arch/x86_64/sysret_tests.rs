//! Exercise the native dispatcher and fallback contract without privilege changes.
use super::super::PerCpuState;
use mirage_abi::syscall::SyscallNumber::{GetPid, Gettid, SchedGetcpu, Write};

#[repr(C)]
#[derive(Debug, Eq, PartialEq)]
struct ResultRegisters {
    rax: u64,
    fast: u64,
}

extern "sysv64" {
    fn __mirage_test_fast_return(
        state: &mut PerCpuState,
        syscall: u64,
        flags: u64,
        rip: u64,
    ) -> ResultRegisters;
}

const END: u64 = 1 << 47;

fn admitted() -> PerCpuState {
    PerCpuState {
        scheduler_rsp: 0x4000,
        core_index: 3,
        user_rsp: END - 1,
        thread_raw: 517,
        fast_pid: 73,
        fast_budget: 3,
        ..PerCpuState::new()
    }
}

fn check_slow(mut state: PerCpuState, syscall: u64, flags: u64, rip: u64) {
    let budget = state.fast_budget;
    let registers = unsafe { __mirage_test_fast_return(&mut state, syscall, flags, rip) };
    assert_eq!(
        registers,
        ResultRegisters {
            rax: syscall,
            fast: 0
        }
    );
    assert_eq!(state.fast_budget, budget);
    assert_eq!(
        (
            state.fast_getpid,
            state.fast_gettid,
            state.fast_sched_getcpu
        ),
        (0, 0, 0)
    );
}

#[test]
fn local_identity_returns_use_one_shared_budget_and_distinct_counts() {
    let mut state = admitted();
    for (call, result) in [(Gettid, 517), (GetPid, 73), (SchedGetcpu, 3)] {
        let registers =
            unsafe { __mirage_test_fast_return(&mut state, call.raw(), 0x202, END - 1) };
        assert_eq!(
            registers,
            ResultRegisters {
                rax: result,
                fast: 1
            }
        );
    }
    assert_eq!(state.fast_budget, 0);
    let registers = unsafe { __mirage_test_fast_return(&mut state, Gettid.raw(), 0x202, END - 1) };
    assert_eq!(
        registers,
        ResultRegisters {
            rax: Gettid.raw(),
            fast: 0
        }
    );
    assert_eq!(
        (
            state.fast_getpid,
            state.fast_gettid,
            state.fast_sched_getcpu
        ),
        (1, 1, 1)
    );
}

#[test]
fn fallbacks_preserve_the_syscall_and_never_charge_the_budget() {
    for call in [GetPid, Gettid, SchedGetcpu] {
        let n = call.raw();
        for flags in [2, 0x302, 0x3202, 0x4202, 0x10202, 0x20202, 0x40202] {
            check_slow(admitted(), n, flags, END - 1);
        }
        for invalid in [END, u64::MAX] {
            check_slow(admitted(), n, 0x202, invalid);
            check_slow(
                PerCpuState {
                    user_rsp: invalid,
                    ..admitted()
                },
                n,
                0x202,
                END - 1,
            );
        }
        for invalid in [
            PerCpuState {
                scheduler_rsp: 0,
                ..admitted()
            },
            PerCpuState {
                thread_raw: 0,
                ..admitted()
            },
            PerCpuState {
                fast_pid: 1,
                ..admitted()
            },
            PerCpuState {
                core_index: crate::kernel::cpu::MAX_CORES as u64,
                ..admitted()
            },
            PerCpuState {
                fast_budget: 0,
                ..admitted()
            },
        ] {
            check_slow(invalid, n, 0x202, END - 1);
        }
        check_slow(admitted(), n | (1 << 32), 0x202, END - 1);
    }
    check_slow(admitted(), Write.raw(), 0x202, END - 1);
}
