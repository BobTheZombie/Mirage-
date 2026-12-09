#ifndef _MIRAGE_SYS_TYPES_H
#define _MIRAGE_SYS_TYPES_H
#include <stddef.h>
#include <stdint.h>
#if !defined(__x86_64__) || __SIZEOF_POINTER__ != 8 || __SIZEOF_LONG__ != 8
#error "Mirage C sysroot currently supports x86_64 LP64 only"
#endif
typedef long ssize_t;
typedef int pid_t;
typedef unsigned int uid_t;
typedef unsigned int gid_t;
typedef unsigned int mode_t;
typedef long off_t;
typedef long off64_t;
typedef unsigned long ino_t;
typedef unsigned long dev_t;
typedef unsigned long nlink_t;
typedef long blksize_t;
typedef long blkcnt_t;
typedef long time_t;
typedef int clockid_t;
/* Native network request lengths are u32. */
typedef uint32_t socklen_t;
typedef uint16_t sa_family_t;
#endif /* _MIRAGE_SYS_TYPES_H */
