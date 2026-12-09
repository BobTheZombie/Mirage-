# GNU bootstrap ports
Obtain the exact upstream release archives from GNU, verify release signatures
using trusted GNU release keys, then place them in sources/ (or GNU_SOURCE_DIR).
- https://ftp.gnu.org/gnu/hello/hello-2.10.tar.gz
- https://ftp.gnu.org/gnu/coreutils/coreutils-8.32.tar.xz

make gnu-programs builds upstream GNU Hello and GNU Coreutils true/false from
source using the Mirage SDK, with a deliberately narrow C-locale portability
adapter. make iso stages those and gnu-smoke into the ext4 root image.
No Linux host binaries are copied. Missing archives fail the build.
The ports retain GPL notices; when distributing the ISO provide corresponding
upstream source archives, this adapter, build scripts and linked runtime source
under the applicable GPL terms. No full Coreutils or NLS support is claimed.
Try hello, hello --version, hello --greeting=Mirage, true, false, gnu-smoke.
The shell supports simple whitespace splitting, absolute paths and /usr/bin
lookup only. No job control, quoting, pipes, redirection or Ctrl-C of a child.

Additional bootstrap ports: echo, printenv, basename and dirname from the same
Coreutils archive. Terminator-rs now supports quoted operands and supplies a
minimal environment. See docs/gnu-userspace-expansion.md for experimental full
package configure/build targets; these are not part of the default ISO.
