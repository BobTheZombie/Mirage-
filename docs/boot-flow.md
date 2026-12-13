# Boot flow

```text
bootloader -> seed-rs -> kernel core -> Mirage-dispatch-rs
           -> SupervisorCreated -> RuntimeVfs /spider-rt
           -> Userspace Loader -> MTSS PID 1 task -> Spider-rs
```

Spider-rs is never invoked as a kernel Rust function. If ELF validation, address-space mapping, MTSS scheduling, or ring-3 entry is incomplete, boot must report Spider-rs as Stub/Failed with the exact reason and must not fake Online.

## Native GNU/QFS profile

Limine loads the kernel, immutable Spider runtime image and Ext4 recovery module from the ISO. With `qfs-root-nvme`, the kernel selects the writable QFS volume on `nvme0n1`; failure is not a silent fallback to Ext4. Spider-rs and its dispatcher bring up the userspace console and GNU Bash when staged. Firmware boot, ELF entry, root mount, and actual PID 1 execution are distinct verification points. See [Building from main](building.md) for the current command and boot diagnostics.
