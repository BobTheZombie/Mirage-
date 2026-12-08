#ifndef _MIRAGE_FCNTL_H
#define _MIRAGE_FCNTL_H
#include <sys/types.h>
#include <features.h>
__BEGIN_DECLS
#define O_ACCMODE 00000003
#define O_RDONLY 00000000
#define O_WRONLY 00000001
#define O_RDWR 00000002
#define O_CREAT 00000100
#define O_EXCL 00000200
#define O_TRUNC 00001000
#define O_APPEND 00002000
#define O_DIRECTORY 00200000
#define O_NOFOLLOW 00400000
#define O_CLOEXEC 02000000
#define O_NONBLOCK 00004000
#define O_LARGEFILE 0
#define AT_FDCWD (-100)
#define AT_REMOVEDIR 0x200
int open(const char *, int, ...);
int openat(int, const char *, int, ...);
#define open64 open
#define openat64 openat
__END_DECLS
#endif /* _MIRAGE_FCNTL_H */
