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
The timer pumps input in signal/canonical modes even without a foreground
read. Background terminal reads queue SIGTTIN; TOSTOP writes and background
attribute changes queue SIGTTOU, with blocked/ignored handling. Canonical
completed lines and full raw buffers currently stop hardware draining;
orphaned process-group semantics and complete terminal flags remain incomplete.
Tests added for raw timing and signal-aware nonlocal jumps; target execution
has not been verified.
