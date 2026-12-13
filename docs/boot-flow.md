# Boot flow

```text
bootloader -> seed-rs -> kernel core -> Mirage-dispatch-rs
           -> SupervisorCreated -> RuntimeVfs /spider-rt
           -> Userspace Loader -> MTSS PID 1 task -> Spider-rs
```

Spider-rs is never invoked as a kernel Rust function. If ELF validation, address-space mapping, MTSS scheduling, or ring-3 entry is incomplete, boot must report Spider-rs as Stub/Failed with the exact reason and must not fake Online.

For the native QFS/GNU profile, Limine loads the kernel and the Spider/Ext4 recovery modules from the ISO. The kernel selects NVMe QFS as the writable normal root; the userspace loader and MTSS admit Spider-rs, which starts the dispatcher and console. See [Building from main](building.md). A boot catalog or PID1 admission is not by itself a full guest acceptance test.
