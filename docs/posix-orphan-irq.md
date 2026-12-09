# Orphaned groups and IRQ input
Snapshot nonorphaned process groups before exit, setsid and setpgid; newly
orphaned groups containing a stopped member receive SIGHUP then SIGCONT.
Children are adopted by live PID1 on exit. Default terminal stop signals
are ignored for orphan groups; background tty operations return EIO when
appropriate. Session-leader terminal hangup and full orphan-zombie reaping
still need native acceptance.
Keyboard producers publish a release-ordered epoch on enqueue, including
IRQ-safe producers. The kernel consumes it outside the IRQ handler and
services tty readiness without waiting for the next periodic timer.
UART polling and controller paths without interrupts retain timer fallback.
No concurrent kernel dispatch is enabled.
