#ifndef _MIRAGE_STATVFS_H
#define _MIRAGE_STATVFS_H
#include <sys/types.h>
#include <features.h>
__BEGIN_DECLS
typedef unsigned long fsblkcnt_t;
typedef unsigned long fsfilcnt_t;
struct statvfs {
    unsigned long f_bsize, f_frsize;
    fsblkcnt_t f_blocks, f_bfree, f_bavail;
    fsfilcnt_t f_files, f_ffree, f_favail;
    unsigned long f_fsid, f_flag, f_namemax;
    /* Mirage extension: type magic and NUL-terminated filesystem name. */
    unsigned long f_type;
    char f_basetype[16];
};
#define ST_RDONLY 1UL
#define ST_NOSUID 2UL
int statvfs(const char *,struct statvfs *);
int fstatvfs(int,struct statvfs *);
#define statvfs64 statvfs
#define fstatvfs64 fstatvfs
__END_DECLS
#endif
