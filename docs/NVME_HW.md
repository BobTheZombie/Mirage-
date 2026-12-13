# Mirage NVMe hardware status — PID1 baseline

The native x86_64 NVMe path in `src/arch/x86_64/nvme.rs` and `nvme_runtime.rs` is distinct from the portable mock/controller abstractions. The native path performs controller bring-up, namespace discovery and block I/O with DMA buffers. The explicit `qfs-root-nvme` feature selects writable QFS on `nvme0n1`.

## Execution profiles

- Baseline native root: `make qemu-smp-qfs-bash SMP_CPUS=6` creates a scratch QFS root and attaches it as NVMe.
- Optional queue features: `NVME_MULTIQUEUE=1`, `NVME_PARALLEL_IO=1`, `NVME_MSIX=1`, `NVME_DEEP_QUEUES=1`. MSI-X notification retains a bounded completion-polling fallback.
- The QFS worker and performance profiles coordinate storage through the existing BSP-owned MTSS execution boundary. See [MTSS hardware](kernel/mtss-hardware.md) and [QFS](fs/qfs.md).

The mainline source is restored from PID1 commit `3ef17a5`; later NVMe code is not included in this baseline. The maintainer reported a successful QEMU boot following a clean rebuild. That is not an independent known-pattern DMA, crash-recovery or physical SSD qualification. Use only disposable emulated disks until real hardware isolation, error recovery and durability are validated. See [Building from main](building.md) for disk preservation and smoke tests.
