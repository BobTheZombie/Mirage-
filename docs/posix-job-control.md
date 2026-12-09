# POSIX job control increment
Stop signals unschedule MTSS threads; SIGCONT re-admits the job. The PCB
retains a separate stopped bit so unrelated IPC, timeout and child wakes
cannot resume it. wait4 supports WUNTRACED/WCONTINUED, consuming each report
without reaping the child. Ctrl-Z is VSUSP in ISIG mode.
Scope: existing single-BSP scheduler; stop/continue currently reactivates
blocked threads on resume, so suspended futex/timer wait preservation and
multi-thread races still require work. The C waitpid loop remains cooperative.
Stop/continue transitions and terminal signal paths require native ring-3
acceptance; no boot or Bash success is claimed.
