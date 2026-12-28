# Mirage ACPI and CPUIdle (M1.1 foundation)

The standard USB and QFS SMP kernel profiles enable `hw-acpi` and
`hw-cpuidle`. Both may be independently omitted from custom profiles.
The ACPI service runs after the heap, kernel mapping and IDT are ready,
before SMP admission. It does not change the existing PIC/LAPIC routing
or the MTSS park/IPI/watchdog protocol.

## ACPI firmware discovery

- Validate RSDP (including ACPI 2+ extended checksum), prefer a checksummed
  XSDT, fall back to a valid RSDT. Validate each child table independently.
- Use only ranges covered by firmware/reserved boot memory map entries.
  Map read-only, non-executable supervisor pages with bounded mapping
  budget (12 MiB including header probes); cap individual tables at
  2 MiB, root-listed entries at 256, and accepted bytes at 8 MiB.
  ACPI/bootloader-reclaimable frames are not returned to the allocator
  by the current kernel. Any future reclamation must preserve these
  mappings or move the catalog to owned copies first.
- Decode FADT fixed hardware metadata (extended and legacy pointers,
  SCI, PM timer, reset, sleep and GPE descriptions, C-state latencies);
  summarize MADT processor and interrupt-controller records. Follow only
  the selected FADT's DSDT, then load checksummed SSDTs in root order.
- Bounded AML namespace loader recognizes common declarations, scopes,
  devices, processors, methods, thermal zones and operation regions.
  Evaluate literals, real resource descriptors, static Name references
  and only zero-argument methods whose entire body is Return of a
  supported static value. No method invocation, arbitrary AML execution,
  Field I/O, heuristic opcode scanning, or execution of dynamic terms.
  A scope that cannot be parsed stops at its enclosing package boundary;
  the namespace reports partial tables, skipped terms and limits.
- Inspect static _CST packages (one Generic Register descriptor per
  state), static _S5 descriptions, and namespace objects. These are
  discovery results, not permission to write hardware registers.

`/proc/acpi` is a bounded table/power/idle summary.
`/proc/acpi_namespace` lists up to 512 discovered objects and the total
count. A validated catalog does not imply complete AML coverage or a
working SCI, EC, battery or thermal driver. Boot continues with degraded
or unavailable firmware status on missing, malformed or unmappable data.
No change to interrupt routing, poweroff, suspend, resume or firmware
control methods is made by this subsystem.

## CPUIdle

| Policy | AP warm-poll budget | Idle instruction |
|---|---:|---|
| auto (default) | 256 PAUSE iterations, 64 after a previous HLT interval > 2 ms | HLT |
| powersave | 0 (final work check still runs) | HLT |
| latency | 256 | HLT |

The BSP continues its existing interrupt-driven HLT path. An AP polls
only after doing real work, then uses the existing parked flag, final
runnable check, watchdog and atomic STI/HLT/CLI sequence. Policy changes
take effect at local executor idle boundaries; no added timer or IPI.
The native `cpuidle` command changes policy via the root-only syscall
285; invalid operations or reserved nonzero arguments are rejected.

The HLT time counter is the existing MTSS wall-clock-domain idle
accounting used by CPUFreq. It includes wake/interrupt overhead and is
**not** a measurement of hardware core or package C-state residency.
C0 warm-poll time, HLT requests/returns and the last elapsed HLT interval
are reported per initialized runtime CPU. CPUID MONITOR/MWAIT capability
and leaf 5 substate bits are informational only. Firmware C2/C3 entries
are never executed; they need verified platform wake, interrupt and
cache/DMA coherency support. No changes to MSRs, voltage or frequency
are made by CPUIdle.

## Hardware acceptance

After rebuilding the USB image (this update adds a rootfs utility), run:

```sh
cat /proc/acpi
cat /proc/acpi_namespace
cat /proc/cpuidle
cpuidle powersave
sleep 2
cpuidle status
cpuidle latency
smp-scale-smoke 6
cpuidle status
cpuidle auto
cpufreq status
cat /proc/mtss
```

Check for the real root/table inventory, namespace partial flags and
candidate descriptors. All six admitted runtime executors on the Renoir
test laptop should appear. HLT requests and returns should advance
(there may be an outstanding request on a parked CPU), HLT time should
increase during idle, and AP warm-poll windows should not increase while
powersave is active. Under load, confirm all workers finish and the
existing CPUFreq/MTSS diagnostics continue to operate. Do not infer C2,
C3 or package residency from HLT duration or CPUID feature bits.
Test USB root reads/writes and keyboard wakeups after each policy.

Host validation: `cargo test -p mirage-acpi`, `cargo test --lib cpuidle_`,
`cargo test --lib procfs`, full USB kernel compile/link and C SDK
compile/link checks. Use `RUST_MIN_STACK=16777216` for kernel tests.
These are not a substitute for live USB/hardware acceptance.

## Public specifications

- UEFI Forum, ACPI 6.5, System Description Tables and FADT:
  https://uefi.org/specs/ACPI/6.5/05_ACPI_Software_Programming_Model.html
- UEFI Forum, ACPI 6.5, AML wire grammar:
  https://uefi.org/specs/ACPI/6.5/20_AML_Specification.html
- UEFI Forum, ACPI 6.6, Processor Configuration and Control:
  https://uefi.org/specs/ACPI/6.6/08_Processor_Configuration_and_Control.html
