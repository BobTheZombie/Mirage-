# Console line discipline and job control

The supervised console launch establishes one controlling session. PID 1 and
the dispatcher stay outside its foreground process group. A fork inherits
the session and group. The shell can group children before exec and choose
a foreground group with `tcsetpgrp`. The group must belong to that session.
A session leader cannot change its own group. Exiting the controlling
session leader hangs up the foreground group.

## Reading and writing

The native termios layout lives in `mirage_abi::termios`. The console uses
a 1 KiB input queue. Canonical reads return at most one record and preserve
the rest of a short read. A typed EOF ends a record without becoming data.
EOF at the start of a record produces a zero-length read. Erase, word erase,
kill, quoted input, CR translation, echo and software flow control use the
configured flags and control characters. Signal and flow-control keys
remain active when the input queue is full.

In noncanonical mode, VMIN counts bytes and VTIME counts tenths of a second.
With VMIN zero, the timeout starts at the read. With both values nonzero,
the timeout starts at the first byte and restarts at each additional byte.
A blocked read tracks the open description generation across wakeups.
Nonblocking reads never wait on that timer. TCSETS preserves pending input
and TCSETSF discards it. The console supports CS8, CREAD and B38400.
Writes complete synchronously. There are no pseudo-terminal pairs.

## Process groups

With ISIG, Ctrl-C, Ctrl-\\ and Ctrl-Z signal the foreground group. A
background read raises SIGTTIN. TOSTOP writes and terminal settings
changes raise SIGTTOU. Blocked or ignored SIGTTIN and orphaned readers
receive EIO. Blocking SIGTTOU lets a shell reclaim the terminal.

MTSS keeps stopped jobs off the runnable queues. A wake that arrives while
a job is stopped is recorded for SIGCONT. Threads blocked on unrelated
operations stay blocked. The C wrapper retries a suspended terminal call
after continuation. The kernel then checks the descriptor and foreground
group again. WUNTRACED and WCONTINUED consume state reports without reaping.

Terminator uses raw input for its editor and restores cooked settings for
foreground programs. It supports eight jobs and four stages per pipeline.
Use a trailing `&` for an external background command, `jobs` to list groups,
and `fg` or `bg` with an optional group number to resume one. A stopped
pipeline retains its terminal settings and the exit status of its last stage.

Run `posix-process` on the guest console to exercise terminal access, a
background stop, foreground transfer, SIGCONT, wait and shell handback.
To test physical key translation, run `mtss-bench 10000000`, press Ctrl-Z,
inspect `jobs`, enter `fg`, then press Ctrl-C.
