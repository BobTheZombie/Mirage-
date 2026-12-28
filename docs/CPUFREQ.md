# Mirage CPUFreq and Ryzen scaling

## Interface

The normal USB profile enables `hw-amd-pstate`. Mirage CPUFreq is the
common control/telemetry frontend; AMD CPPC MSR and AMD architectural
legacy P-state control are the currently implemented hardware backends.
The firmware mode is the default. No power-control writes occur at
boot. No Intel HWP, ACPI _PSS/_CPC AML, or shared-memory CPPC backend
is implemented. Non-AMD physical x86 hardware can expose the generic
CPUID-gated counter telemetry without a scaling backend.

```sh
cpufreq status
cpufreq firmware
cpufreq balanced
cpufreq performance
cpufreq powersave
cpufreq dynamic
cpufreq enable-cppc
```

Status is also available via `cat /proc/cpufreq` (a read-only per-open
snapshot) and `cat /proc/amd_pstate`. The original amd-pstate utility
and four-mode syscall remain ABI compatible. The new CPUFreqControl
syscall (284) accepts a root-only operation 0..5 in arg0: firmware,
balanced, performance, powersave, dynamic, explicitly enable CPPC.
All remaining arguments must be zero. A successful submission is
not proof that all processors applied it. Check the per-CPU status.

## Online utilization governor

The dynamic mode is explicitly requested by root, not by the kernel
scheduler. The generic governor produces a normalized 0..1000 demand;
backend mechanisms translate it to hardware control requests.

- Sample at local executor/main-loop boundaries approximately every
  50 ms, using existing monotonic time and accumulated HLT idle time.
  No new periodic IRQ is required; parked APs use MTSS's existing wake
  path/watchdog. There is no guarantee of a hard 50 ms deadline if a
  CPU is busy in a long kernel operation or interrupts are delayed.
- Busy utilization includes kernel work and scheduler/barrier spinning
  as well as user work. MTSS user execution time is reported separately.
  Saturate busy and user deltas at the interval length. A missing,
  zero-time or stale (>2 s) sample is not treated as load.
- Target demand is utilization with 25% headroom, capped at 100%,
  rounded up in 12.5% buckets. Increase immediately; reduce by no more
  than one bucket per sample (about 400 ms for full-range decay).
- The Ryzen MSR CPPC backend uses a desired-performance request
  interpolated within the live min/max fields and an inverse EPP
  hint. Both are relative performance units, not MHz. Firmware may
  ignore the desired field in autonomous mode and use EPP instead.
  Thermal, current, power, and firmware constraints still govern
  the delivered frequency. Never alter the firmware's min/max fields.
- Legacy AMD P-state backend maps demand to the nearest enabled index
  within the just-read hardware limits. It will also be considered
  when CPPC is known disabled (not if CPPC is active or its probe
  faults). An independently advertised and readable HW_PSTATE
  interface is mandatory; never write a legacy command when CPPC was
  observed disabled but has since become active.
- All normal writes happen on the owning CPU at safe dispatch/idle
  boundaries. Re-check limits before each dynamic evaluation, skip
  writes for identical requests, verify changed requests by readback,
  and stop refreshes for that CPU if a request faults or fails validation.
  Root may submit a new policy generation to retry. No raw MSR access
  is exposed to userspace and no voltage, P-state table, SMU or
  boost register is modified.

## Explicit Ryzen Renoir CPPC activation

The Dell Ryzen 5 4500U test reported CPPC support but a clear enable
bit on six admitted CPUs. The driver now tries the legacy mechanism
when this condition is known, and exposes an **opt-in** CPPC activation
transaction. Activation is not required to use a validated legacy
backend. Do not attempt activation on a production machine without
a recovery boot path.

The CPPC enable MSR is package-scoped. This first implementation
is restricted to AuthenticAMD family 17h model 60h (Renoir),
non-hypervisor/MSR/CPPC-capable, with extended topology support,
non-SMT, one complete package whose CPUID APIC-width and logical
processor count agree across every admitted executor. The firmware
policy must be active and any previous firmware restoration completed.
All CPUs must have observed CPPC disabled; partial admission and
other models are refused. This deliberately does not implement
multi-package or SMT activation coordination.

1. The BSP reads and saves CPPC_ENABLE, writes only its enable bit,
   and verifies exact readback. Each admitted executor is notified.
2. Every CPU reads its own CAP1 and REQUEST (bounded 32 attempts).
   CAP1 may only become usable after enabling, so validation must
   occur after the package enable and before any performance request.
   Require nonzero ordered capabilities and a valid current request;
   do not derive arbitrary min/max values for missing firmware data.
3. No scaling requests are issued until all processors acknowledge.
   On success, publish the validated per-CPU register snapshot as
   the CPPC backend. The policy remains firmware until explicitly changed.
4. On invalid reads, capabilities, requests, or a 500 ms rendezvous
   deadline, the BSP restores the saved enable register and reads back
   the result. If rollback fails, disable both control paths and
   report a hardware reboot requirement. Do not retry activation in
   the same boot after failure. The original backend remains available
   if rollback succeeded. No unbounded AP wait.
5. Firmware mode after successful activation restores the captured
   CPPC hints within live limits, not the original disabled package
   state. A fresh hardware restart is required to test original
   firmware initialization again (Mirage's soft runtime restart
   does not reset the CPU). No settings are persisted to QFS.

Treat `cppc_enable_eligible=true` as eligibility of that CPU only,
not evidence that the package transaction will succeed. In particular,
a Renoir firmware advertising CPPC but returning an invalid CAP1 or
unset request will cause rollback rather than guessed firmware bounds.
There is no AML ownership handoff, so explicit enable is experimental.

## Actual frequency telemetry

If CPUID leaf 6 ECX bit 0 advertises the effective-frequency interface
and MSRs are supported on physical hardware, take MPERF/APERF/MPERF
snapshots on the local CPU without clearing or writing the counters.
Guard all reads; disable the counter source on a fault. Reject
counter resets, no-progress samples, implausible values, stale windows
and excessively skewed reads. Report unavailable rather than zero
or a fabricated clock if there is no valid sample.

- `busy_permille`: non-HLT portion of the preceding interval.
- `user_permille`: accounted ring-3 execution portion of the interval.
- `demand_permille`: next governor demand, even in observation-only mode.
- `applied_demand_permille`: last successful dynamic evaluation.
- `effective_wall_khz`: measured APERF cycles divided by wall-clock
  time, including idle time. This is an effective average frequency
  over that interval, not the active instantaneous core clock.
- `aperf_mperf_permille`: actual-to-reference active clock ratio;
  1000 means the reference frequency. No unverified conversion to
  active MHz is attempted.
- `control_updates`: successful control evaluations.
- `control_writes`: changed control requests confirmed by readback.
- `activation_ack`: 0 pending/not attempted, 1 validated, 2 invalid.
  Raw activation CAP1/REQUEST are printed for diagnosis after an attempt.

## Bare-metal test

The updated CLI is staged automatically into QFS. An ESP-only update
does not install new CLI binaries. Build a new root image once or
install the native `build/libmirage/cpufreq` using the existing
offline QFS tools.

```sh
cat /proc/cpufreq
# If legacy-pstate or cppc-msr is available, no explicit enable is needed:
cpufreq dynamic
cpufreq status
mtss-bench 5000000
cpufreq status
cpufreq firmware
```

Test the optional CPPC path from firmware mode only, after all
executors have restored policy:

```sh
cpufreq enable-cppc
sleep 1
cpufreq status
```

Only if `cppc_activation: enabled` and every CPU reports a usable
backend, select dynamic mode. In a second terminal, or by starting a
short finite background workload, observe multiple status snapshots
while load runs and after idle. Check that generation and successful
control updates/writes advance and effective-clock observations
change. Compare policies without treating requested P-state or
CPPC units as measured MHz. Restore firmware policy at the end.

Host checks: with RUST_MIN_STACK=16777216 run cargo test --lib cpufreq_,
cargo test --lib pstate_, cargo test --lib procfs. Build the USB/SMP
kernel with hw-amd-pstate and run SDK compile/link checks. These
checks do not establish live hardware frequency control or CPPC
activation acceptance.

## Public references

- AMD64 Architecture Programmer's Manual, Volume 2 (24593), effective
  frequency and CPPC architectural interface:
  https://www.amd.com/content/dam/amd/en/documents/processor-tech-docs/programmer-references/24593.pdf
- AMD Family 17h Model 60h PPR (55922-A1-PUB), Renoir reference:
  https://www.amd.com/content/dam/amd/en/documents/processor-tech-docs/programmer-references/55922-A1-PUB.zip
  The implementation gates on the advertised architectural features,
  not an undocumented model-dependent frequency formula.
- AMD public CPPC MSR interface description:
  https://lkml.iu.edu/2109.3/01702.html
- AMD developer's public clarification of CPPC package scope:
  https://lkml.rescloud.iu.edu/2305.3/07024.html
- AMD developer's public explanation of post-enable capability
  initialization and Renoir support:
  https://old-list-archives.xen.org/archives/html/xen-devel/2025-01/msg00960.html
- Linux CPUFreq CPPC active/passive/guided mode documentation for
  conceptual comparison (no Linux driver code copied):
  https://docs.kernel.org/6.5/admin-guide/pm/amd-pstate.html
