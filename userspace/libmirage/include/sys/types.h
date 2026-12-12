#ifndef _MIRAGE_SYS_TYPES_H
#define _MIRAGE_SYS_TYPES_H
#include <stddef.h>
#include <mirage/time-types.h>
#if !defined(__x86_64__) || __SIZEOF_POINTER__ != 8 || __SIZEOF_LONG__ != 8
#error "Mirage C sysroot currently supports x86_64 LP64 only"
#endif
/* Traditional BSD aliases used by GNU configure and portable Unix code.
 * Real typedefs prevent target config.h from defining these names as macros
 * that collide with host libc typedefs in native build generators. */
typedef unsigned char u_char;
typedef unsigned short u_short;
typedef unsigned int u_int;
typedef unsigned long u_long;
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
/* Native network request lengths are u32. */
typedef __UINT32_TYPE__ socklen_t;
typedef __UINT16_TYPE__ sa_family_t;
#endif /* _MIRAGE_SYS_TYPES_H */
