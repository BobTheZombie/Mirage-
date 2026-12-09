# Signal-aware jumps and terminal timing
Native sigsetjmp saves integer SysV context and optionally the signal mask.
Siglongjmp uses ABI 144 to validate the buffer, executable target and writable
stack and atomically replace the ring-3 return context. It can abandon the
one saved signal frame on Mirage's normal downward-growing stack. Alternate
signal stacks, nested signal delivery, and vector context are not supported.
Plain longjmp remains an integer-only userspace jump.

Raw tty reads now model all four VMIN/VTIME cases with a bounded input buffer
and monotonic decisecond deadlines. Nonblocking reads override those thresholds.
TCSAFLUSH discards pending input and drains up to 256 hardware bytes; output
is synchronous, so TCSADRAIN is currently immediate. VSUSP queues SIGTSTP.
Timing depends on hardware polling and the kernel tick, not IRQ-driven wakeups.
Input-generated signals currently require a foreground read; background
SIGTTIN/SIGTTOU and orphaned process-group semantics remain incomplete.
Tests added for raw timing and signal-aware nonlocal jumps; target execution
has not been verified.
