#ifndef _MIRAGE_FCNTL_H
#define _MIRAGE_FCNTL_H
#include <sys/types.h>
#include <features.h>
__BEGIN_DECLS
#define O_ACCMODE 00000003
#define O_RDONLY 00000000
/* Portable directory-search fallback (as on systems without O_SEARCH).
 * Pair with O_DIRECTORY. Native search-only descriptors are not available:
 * directory opens still require the usual read permission. */
#define O_SEARCH O_RDONLY
#define O_WRONLY 00000001
#define O_RDWR 00000002
#define O_CREAT 00000100
#define O_EXCL 00000200
#define O_NOCTTY 00000400
#define O_TRUNC 00001000
#define O_APPEND 00002000
#define O_DIRECTORY 00200000
#define O_NOFOLLOW 00400000
#define O_CLOEXEC 02000000
#define O_NONBLOCK 00004000
#define O_LARGEFILE 0
/* Native Unix byte streams have no DOS text/binary translation.
 * Both portability flags are intentionally zero, including for Gnulib. */
#define O_BINARY 0
#define O_TEXT 0
#define AT_FDCWD (-100)
#define AT_SYMLINK_NOFOLLOW 0x100
#define AT_REMOVEDIR 0x200
#define AT_SYMLINK_FOLLOW 0x400
#define F_DUPFD 0
#define F_GETFD 1
#define F_SETFD 2
#define F_GETFL 3
#define F_SETFL 4
#define F_DUPFD_CLOEXEC 1030
#define FD_CLOEXEC 1
int fcntl(int,int,...);
int open(const char *, int, ...);
int openat(int, const char *, int, ...);
int creat(const char *,mode_t);
#define creat64 creat
#define open64 open
#define openat64 openat
__END_DECLS
#endif /* _MIRAGE_FCNTL_H */
