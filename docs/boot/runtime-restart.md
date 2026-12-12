# Same-image kernel runtime restart

Mirage supports an experimental in-place runtime restart for full-boot QFS
systems. This is not a firmware reboot, CPU reset, or replacement of the
loaded kernel executable. Save userspace work before requesting it.

## Build and install

```sh
make kernel-restart-check
```

New GNU root images include /usr/bin/kernel-restart. To install on the
existing QFS image, shut down QEMU first, retain an offline backup, then run:

```sh
cp --reflink=auto build/qfs-root.img build/qfs-root.img.pre-restart
make qfs-install-kernel-restart
make qemu-smp-qfs-perf
```

The installer builds the static utility, copies the disk, adds the single
new /kernel-restart file, validates the copy with fsck, and only then
replaces the image. It refuses an existing destination. Never modify an
image attached to a running guest.

Inside Mirage:

```sh
/kernel-restart --yes
```

For a new root image use kernel-restart --yes. The trusted early debug
shell also accepts restart. The syscall ABI is append-only number 279,
with an explicit confirmation token and effective UID zero requirement.

## Ownership and ordering

- Validate the immutable Spider-rs and dispatcher ELF images before
  accepting the request.
- Drain sequential and deferred QFS writes, verify journal cleanliness,
  and flush storage. Refuse admission on failure.
- Stop admitting new user batches. The outer BSP loop consumes the
  request after the existing batch and all scoped storage workers join.
- Recheck durability and switch to the shared kernel CR3.
- Close open descriptions (including last-close transactions), sync
  again, terminate every process and reclaim user mappings.
- Reset MTSS task state, process/thread tables, IPC, descriptor state,
  timers, futexes, capabilities, service claims and terminal ownership.
- Recreate the supervisor services and MTSS, reserve PID1, and admit
  Spider-rs from the existing boot runtime. PID1 launches its dispatcher
  and the ordinary Bash console again.
- Advance a runtime generation counter. Preserve the hardware device
  registry, physical allocator, kernel mappings, interrupt and NVMe
  controller state, the QFS mount, and monotonic hardware time.

A failed preflight cancels without destroying tasks. A failure after
destructive teardown begins is fatal; the BSP must not resume partially
reset process state. This mechanism is designed for the existing joined
executor and synchronous block API boundaries. It is not a recovery path
from an arbitrary panic, active driver corruption or independently
outstanding DMA owned by a future async driver.

## Validation

Run the restart twice and verify a persistent file remains accessible.
Expect one line for teardown and one generation marker per restart:

```text
[restart] rebuilding kernel runtime; hardware retained
[restart] runtime generation=1 PID1 admitted
BASH [SPAWNED]
```

The original firmware and Limine boot banners must not recur. Existing
userspace tasks do not survive, and unflushed userspace buffers are lost.
The kernel text, hardware driver statics, physical allocator and mounted
filesystem are not reloaded. A true replacement-kernel jump requires a
separate kexec-style image loader, reserved trampoline and driver shutdown
protocol.
