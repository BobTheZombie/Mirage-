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
