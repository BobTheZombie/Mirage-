# GNU userspace expansion
Bootstrap ISO builds upstream Coreutils 8.32 true, false, echo, printenv,
basename and dirname plus GNU Hello and gnu-smoke. The narrow adapter
does not provide GNU option permutation, NLS or all Gnulib semantics.
Terminator preserves case, supports quoted arguments, and supplies PATH,
HOME, PWD, LANG, TERM and SHELL. The 2x bitmap terminal keeps boot UI small.
Libc adds environment mutation, atexit, getline/getdelim and cooperative
wait/waitpid; the fork wrapper is experimental and unverified.

Full package ports are deliberately not enabled by default. The build fetches and SHA256-verifies the bootstrap archives automatically. Use `make gnu-sources-all` to fetch and safely extract all pinned packages; `GNU_OFFLINE=1` requires a verified local cache. Existing unmarked extracted trees must be moved aside. Pinned source trees under sources/: coreutils-8.32, grep-3.11, sed-4.9,
bash-5.2 and Python-3.12.10. Run
`make gnu-port-probe GNU_PORT=grep` (or coreutils, sed, bash, python).
Use `make gnu-port-build GNU_PORT=grep` to attempt compilation after configure.
This runs actual configure with an SDK-only compiler and generic freestanding
cross host. Inspect build/ports/<package>/config.log. It is not a successful
port, and does not install binaries. Python requires a matching build Python
3.12; the SDK still lacks floating-point ABI, dynamic VM, libm and many APIs.

Remaining shared prerequisites: regex/locale and Gnulib portability;
getopt permutation, large-file and filesystem mutation semantics; safe execve
with inherited credentials, verified fork/exec, terminal EOF/blocking and
signals/job control; real clocks, poll, mmap, scalable allocator; pthread/TLS,
setjmp, floating point/SSE context, libm and CPython platform integration.
Do not enable -msse or remove -mgeneral-regs-only until MTSS saves extended
register state. Do not claim full GNU support until built and tested on Mirage.
