# POSIX job control increment
Stop signals unschedule MTSS threads; SIGCONT re-admits the job. The PCB
retains a separate stopped bit so unrelated IPC, timeout and child wakes
cannot resume it. wait4 supports WUNTRACED/WCONTINUED, consuming each report
without reaping the child. Ctrl-Z is VSUSP in ISIG mode.
Scope: existing single-BSP scheduler. Resume-ready state distinguishes
threads suspended while runnable from threads already blocked on another
operation; wake notifications received during suspension are deferred.
Multi-thread races and orphaned-group rules require further acceptance. The C waitpid loop remains cooperative.
Stop/continue transitions and terminal signal paths require native ring-3
acceptance; no boot or Bash success is claimed.

## Native Bash without job control

The boot dispatcher assigns its Bash console child an independent session and process group before first dispatch and designates that group as foreground. Ordinary fork/exec children inherit the group, so they may read the console and use supported TCSETS modes without requiring the no-job-control Bash port to call tcsetpgrp. The dispatcher and other sessions remain excluded. The legacy Terminator single-PID fallback is unchanged. This does not add full Bash job-control support; validate foreground/background signal behavior and the native POSIX smoke test separately.
