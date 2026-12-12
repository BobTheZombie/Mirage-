#ifndef _MIRAGE_SYS_VFS_H
#define _MIRAGE_SYS_VFS_H
#include <sys/statvfs.h>
#include <features.h>
__BEGIN_DECLS
/* Native Mirage LP64 layout, not Linux's binary struct statfs ABI.
 * Identical field offsets to the typed statvfs syscall payload. */
struct statfs {
    unsigned long f_bsize, f_frsize;
    fsblkcnt_t f_blocks, f_bfree, f_bavail;
    fsfilcnt_t f_files, f_ffree, f_favail;
    unsigned long f_fsid, f_flags, f_namelen;
    unsigned long f_type;
    char f_fstypename[16];
};
int statfs(const char *,struct statfs *);
int fstatfs(int,struct statfs *);
#define statfs64 statfs
#define fstatfs64 fstatfs
__END_DECLS
#endif
