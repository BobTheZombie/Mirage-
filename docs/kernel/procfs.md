# Native Mirage procfs diagnostics

The kernel reserves /proc as a read-only VFS overlay regardless of the disk root
(QFS or ext4). A disk entry named proc is shadowed by the overlay.
It exposes /proc and /proc/kernel directories; no disk files or periodic
userspace writers are required. Directory and regular-file modes are 0555
and 0444. Procfs is statvfs type 0x9fa0 (proc). Proc regular-file stat size is
zero, as on Linux; SEEK_END uses the snapshot's real byte count.

Each regular-file open captures a bounded, fallibly allocated snapshot on the
BSP. read/pread/seek operate on immutable bytes; dup/fork share the existing
open description and offset, and final close or runtime reset frees the
snapshot. Reopen for updated values. The per-open size limit is 96 KiB, and
allocation failure returns ENOSPC. No kernel addresses or raw memory exposed.

| Path | Data |
| --- | --- |
| /proc/meminfo | Allocator frames, boot usable/reserved bytes, heap committed/reserved/allocated/peak; MemAvailable is a conservative free-frame lower bound |
| /proc/uptime | Monotonic PIT-based seconds and aggregate elapsed HLT idle time (excludes busy polling and barrier spinning) |
| /proc/cpuinfo | MTSS online logical CPUs, CPUID vendor/family/model/stepping/brand sampled on BSP; not per-AP CPUID validation |
| /proc/interrupts | Common Rust IDT aggregate and per-CPU vector counters, PIT ticks and external IRQ count; early unattributed and assembly-only fast paths are not included in per-CPU totals |
| /proc/mtss | Runtime scheduler ticks, CPU/process/thread counts, work steals, per-core dispatch/idle cycles and 1 kHz deadline heap occupancy; hardware builds expose lifetime dispatch, preemption, migration, local syscall, wake IPI, LAPIC reload and optional storage worker counters |
| /proc/qfs | Root volume geometry, live extended-QFS capacity and cached table counts, pending writeback/sequential bytes and error state when enabled; ext4 reports QFS unavailable |
| /proc/kernel/restart | Runtime generation, pending flag, mode, build/runtime availability, PID1 first-syscall state and monotonic uptime |

Runtime-specific scheduler state resets during same-image restart; hardware
telemetry and monotonic time are lifetime counters. The restart endpoint is
diagnostic only; authorization and restart requests still use the existing
KernelRestart syscall. No /proc/PID hierarchy, mounts API, /proc/self, complete
Linux IRQ table, per-CPU IDT accounting, or Linux procfs ABI is claimed.

## Validation

Run the existing Rust host kernel tests (including procfs unit tests), then
build the same native-storage/MTSS QEMU ISO used for the restart smoke test.
At the guest prompt:

```sh
ls -l /proc /proc/kernel
for f in meminfo uptime cpuinfo interrupts mtss qfs kernel/restart; do
    cat "/proc/$f" || break
done
cat /proc/uptime
sleep 1
cat /proc/uptime
echo forbidden > /proc/meminfo
touch /proc/not-a-real-file
cat /proc/not-a-real-file
cat /proc/kernel/restart
/kernel-restart --yes
```

After the new shell appears, reopen /proc/kernel/restart, /proc/uptime,
/proc/meminfo, /proc/mtss and /proc/qfs. The generation should increment by
one, uptime must not regress, hardware CPU execution should resume, and the
QFS volume remains writable. Repeat using a disposable QFS image. Check
physical free frames and heap allocated bytes across repeated restart cycles
after the system reaches comparable workload states.
