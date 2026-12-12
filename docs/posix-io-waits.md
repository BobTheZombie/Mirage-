# POSIX I/O increment
Open-file status flags are shared by dup/fork. F_GETFL now returns libc O_*
bits, F_SETFL updates append/nonblocking, pipe2 and open accept O_NONBLOCK.
Broken pipe writes queue SIGPIPE and return EPIPE if execution continues.
The native C READ/WRITE wait flag registers a bounded per-thread record and
blocks in MTSS; readiness or an unmasked signal wakes the waiter. Wait records
retain descriptor numbers and byte counts, never user pointers. libc retries
after EAGAIN, and returns EINTR after interrupted waits.
Pipe/event readiness is checked at dispatch; hardware console input is
buffered at timer ticks, and waiters are woken only for input, EOF, a read
deadline, or a foreground-group change. Keyboard and UART do not yet have a
common IRQ wake notification. Device/socket blocking, eventfd write overflow, simultaneous
descriptor close/reuse in multithreaded processes, and complete poll/select
semantics are not covered. Native tests and full boot acceptance pending.

I/O wait records also capture open-description generation to reject a closed
and recycled descriptor while parked. eventfd overflow now blocks or returns
EAGAIN, with readiness based on the pending increment rather than generic
write readiness. Full close/reuse ordering across the userspace retry boundary
and multithreaded POSIX close semantics remain unverified.
