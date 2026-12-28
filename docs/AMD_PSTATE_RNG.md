# Native hardware RNG and AMD performance states

## Hardware RNG

The x86-64 kernel checks CPUID on the executing CPU before using RDRAND
or RDSEED. RDRAND is the bulk data source, with RDSEED as a bounded
fallback. Each instruction source gets at most 32 attempts per word.
The kernel rejects all-zero, all-one and consecutive identical words
as basic stuck-output checks; this is not independent validation of
the hardware entropy generator or a cryptographic certification.

- `/dev/rng`, `/dev/random` and `/dev/urandom` are aliases for the
  same virtual character device, mode 0444, independent of QFS inodes.
  All three have the same nonblocking hardware-only semantics; there
  is no Linux-style blocking entropy pool. Read requests are bounded
  to 4096 bytes and may return a positive short count. A zero-length
  read succeeds. An unavailable source fails with ENODEV; an exhausted
  source fails with EIO if no bytes were produced. Writes and seeks
  are not supported.
- The Mirage ABI provides GetRandom (282), flags zero only. It uses the
  same engine and checks user memory. Native libc `getentropy()`
  requests exactly the specified number of bytes (at most 256) and
  fails on an incomplete result. There is no clock, PID, or fixed-seed
  fallback. Rebuild userspace against the updated SDK for this path.
- `/proc/rng` reports available instructions and data/error counters.
  Instruction availability does not prove source quality or successful
  reads. CPUID support is not AMD-specific; other x86-64 CPUs and VMs
  can expose this interface as well.

## AMD performance control

See [CPUFREQ.md](CPUFREQ.md) for the newer generic CPUFreq interface,
dynamic utilization governor, legacy fallback and optional guarded
Renoir package activation.

The `hw-amd-pstate` feature is enabled in the normal USB kernel profile.
It does not change performance settings during boot. Discovery occurs
on each admitted CPU, after installing its exception handlers. Only
AuthenticAMD, MSR-capable, non-hypervisor CPUs are considered.

Two explicit, mutually exclusive hardware mechanisms are supported:

- MSR CPPC: CPUID 80000008h EBX bit 27, firmware-enabled CPPC,
  ordered and nonzero capability limits, and a valid current request.
  The driver preserves the firmware's min/max performance limits.
  Explicit policies request autonomous control (desired performance 0)
  with EPP 0 (performance), 128 (balanced), or 255 (powersave).
  No package-level CPPC enable is attempted by default. Optional
  root-requested activation is described in CPUFREQ.md. No boost, SMU,
  voltage or frequency-table writes are performed. A faulting CPPC
  probe is reported rather than used to select legacy control.
- Legacy hardware P-states: for AMD family 17h/19h only, with
  CPUID 80000007h EDX bit 7 and successfully read architectural P-state
  registers. The driver reads the live limits and firmware-enabled
  definitions before choosing the fastest, nearest middle, or slowest
  allowed state. These three original policies are fixed requests;
  the new CPUFreq dynamic governor can also select among these indices.
  No private or model-specific voltage/frequency formulas are used.

The default policy is `firmware`, leaving firmware settings unchanged.
Root can submit a different policy using syscall AmdPstatePolicy (283),
or the bundled `amd-pstate` command. Each online executor handles its
own MSRs, rather than having the BSP write MSRs remotely. The generation
is queued asynchronously, and the AP wake path uses MTSS. Faulting
optional RDMSR/WRMSR instructions recover only at two exact kernel
instruction sites for #GP(0); other exceptions keep their existing path.
A failed policy application is recorded and is not retried indefinitely.

`amd-pstate firmware` restores the initially observed EPP and desired
performance where valid (or the nearest allowed saved legacy request).
It does not override new firmware limits. Before testing a soft reboot,
restore firmware policy; a same-kernel restart is not a new hardware
boot. Policies have no persistent on-disk setting.

`/proc/amd_pstate` exposes the requested policy/generation, per-CPU
backend, success/failure/pending state, and capability/command data.
Applied means the requested control register read back successfully;
it does not mean the CPU is running at a particular frequency.
Legacy sampled P-state is a snapshot at probe/application, not a live
MHz measurement. Some AMD systems, including firmware configurations
on older Zen hardware, may expose only ACPI shared-memory CPPC. Mirage
does not yet have AML evaluation of _CPC or a shared-memory CPPC
transport; those systems are not claimed supported by this driver.
Virtualized hardware power control is deliberately skipped.

## Validation and bare-metal acceptance

Kernel tests (with `export RUST_MIN_STACK=16777216` for the existing
large kernel test fixtures): `cargo test --lib rng_`, `cargo test --lib pstate_`,
`cargo test --lib procfs`. Build the SDK with its normal checks and the
USB kernel profile. The bundled tools are installed in the QFS root
image. Rebuild the root image at least once (an ESP-only flash updates
the kernel but does not install the new userspace tools/libc).

At the Mirage shell:

```sh
cat /proc/rng
ls -l /dev/rng /dev/random /dev/urandom
rng-smoke
dd if=/dev/rng of=/dev/null bs=4096 count=16
python3 -c 'import os; print(os.urandom(32).hex())'
amd-pstate status
amd-pstate balanced
amd-pstate status
amd-pstate performance
amd-pstate status
amd-pstate powersave
amd-pstate status
amd-pstate firmware
amd-pstate status
```

Python requires the optional Python userspace port. For each policy,
allow the executors to service the generation before checking status.
Check every admitted CPU, and stop if unsupported or failed rather
than treating a successful submission as a successful hardware write.
RNG hardware compliance, physical power changes, and operation on
the Dell/Renoir are hardware acceptance tests, not proven by unit
tests or a linked kernel. No actual machine has been exercised by
this implementation's build-time checks.

## Public register/instruction references

- AMD64 Architecture Programmer's Manual vol. 3 (24594), CPUID and
  RDRAND/RDSEED instruction descriptions:
  https://www.amd.com/content/dam/amd/en/documents/processor-tech-docs/programmer-references/24594.pdf
- AMD64 Architecture Programmer's Manual vol. 2 (24593), hardware
  P-state control architecture, CPUID and MSR instructions:
  https://www.scs.stanford.edu/~zyedidia/docs/x86/amd-manual.pdf
- AMD Family 17h Models 00h–2Fh OSRR (56255), example documented legacy
  P-state register layout (not a Renoir-specific reference):
  https://www.amd.com/content/dam/amd/en/documents/processor-tech-docs/programmer-references/56255_OSRR.pdf
- AMD Family 19h Model 51h PPR (56569), CPPC register descriptions:
  https://docs.amd.com/v/u/en-US/56569-A1-PUB_3.03
- Public CPPC MSR interface description:
  https://lkml.iu.edu/2109.3/01702.html
- Linux documentation, MSR vs shared-memory CPPC distinction:
  https://docs.kernel.org/6.14/admin-guide/pm/amd-pstate.html

This implements only architectural feature-gated controls and validates
register contents at runtime. It is not a certification of every
family/model/stepping; model-specific hardware paths require matching
public PPRs and physical validation per AMD_PLATFORM_REFERENCES.md.
