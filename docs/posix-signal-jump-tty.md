# Signal-aware jumps and terminal timing
Native sigsetjmp saves integer SysV context and optionally the signal mask.
Siglongjmp uses ABI 144 to validate the buffer, executable target and writable
stack and atomically replace the ring-3 return context. See [nested signal delivery](posix-nested-signals.md) for signal frames and
alternate stacks. Plain longjmp remains an integer-only userspace jump.

The [console and job control guide](posix-job-control.md) describes
VMIN/VTIME deadlines, canonical records, background signals and terminal
handoff. Keyboard IRQs publish an input epoch. The BSP polls serial input
and keyboard fallbacks on timer ticks and processes control characters
even behind complete canonical records.
