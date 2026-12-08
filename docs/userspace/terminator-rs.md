# Terminator-rs

Native no_std foreground system console for GNU/Mirage, installed at
/usr/bin/terminator-rs (not in /spider-rt). The Spider dispatcher requires
the boot units, runs the finite M1 diagnostic, reaches default.target, then
spawns terminator-rs.service. The terminal itself emits its RUNNING marker.
The kernel grants one foreground console to a Supervisor-authorized spawn;
stdin uses the common keyboard event queue and COM1, stdout uses the
existing write syscall with foreground framebuffer ownership. No kernel shell
or simulated prompt. Boot UI remains until the first actual terminal write.

The ISO now contains a separate read-only ext4 root module, because loose
ISO files were not a mounted VFS root. The existing Spider module is unchanged.
The root module is preferred by the existing boot-source selection; storage
boot profiles need explicit root-selection testing before release.

Commands: help, clear, echo, pwd, cd, ls, cat, uname, id, pid, exit.
Line editing is bounded; Ctrl-C/Ctrl-L, backspace, CR/LF and serial escape
sequence suppression. No job control, PTYs, login/authentication, general
external-command shell, full ANSI rendering, Unicode, or production TTY semantics.
This is a privileged single-user bring-up console, not a multi-user login.

Acceptance (not yet executed): cargo test -p spider-rs --bin terminator-rs;
cargo test -p spider-rs --bin spider-rsd; make spider-rs-check;
MIRAGE_REUSE_IMAGE=0 make iso; boot fresh ISO with framebuffer and USB/PS2 or
serial; check DEFAULT TARGET [STARTED], then TERMINATOR-RS [RUNNING] from the
real process; type pwd, ls /usr/bin, cat /etc/spider/units/default.target,
id, help and exit. Check failed M1/required unit prevents terminal start.
Do not claim boot success until this has passed on real target or QEMU.
