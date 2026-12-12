#ifndef _MIRAGE_SYS_STAT_H
#define _MIRAGE_SYS_STAT_H
#include <sys/types.h>
#include <time.h>
#include <features.h>
__BEGIN_DECLS
/* Layout is Mirage CStat, not Linux/glibc struct stat. */
struct stat {
    dev_t st_dev; ino_t st_ino; mode_t st_mode; nlink_t st_nlink;
    uid_t st_uid; gid_t st_gid; dev_t st_rdev; off_t st_size;
    blksize_t st_blksize; blkcnt_t st_blocks;
    struct timespec st_atim, st_mtim, st_ctim;
};
#define st_atime st_atim.tv_sec
#define st_mtime st_mtim.tv_sec
#define st_ctime st_ctim.tv_sec
/* Special tv_nsec values for POSIX timestamp requests. */
#define UTIME_NOW  ((1L << 30) - 1)
#define UTIME_OMIT ((1L << 30) - 2)
#define S_IFMT 0170000
#define S_IFIFO 0010000
#define S_IFCHR 0020000
#define S_IFDIR 0040000
#define S_IFBLK 0060000
#define S_IFREG 0100000
#define S_IFLNK 0120000
#define S_IFSOCK 0140000
#define S_ISFIFO(m) (((m)&S_IFMT)==S_IFIFO)
#define S_ISCHR(m) (((m)&S_IFMT)==S_IFCHR)
#define S_ISDIR(m) (((m)&S_IFMT)==S_IFDIR)
#define S_ISBLK(m) (((m)&S_IFMT)==S_IFBLK)
#define S_ISREG(m) (((m)&S_IFMT)==S_IFREG)
#define S_ISLNK(m) (((m)&S_IFMT)==S_IFLNK)
#define S_ISSOCK(m) (((m)&S_IFMT)==S_IFSOCK)
/* These special object types are not exposed through native stat. */
#define S_TYPEISMQ(s) ((void)(s),0)
#define S_TYPEISSEM(s) ((void)(s),0)
#define S_TYPEISSHM(s) ((void)(s),0)
#define S_TYPEISTMO(s) ((void)(s),0)
#define S_ISUID 04000
#define S_ISGID 02000
#define S_ISVTX 01000
#define S_IRWXU 0700
#define S_IRUSR 0400
#define S_IWUSR 0200
#define S_IXUSR 0100
#define S_IRWXG 0070
#define S_IRGRP 0040
#define S_IWGRP 0020
#define S_IXGRP 0010
#define S_IRWXO 0007
#define S_IROTH 0004
#define S_IWOTH 0002
#define S_IXOTH 0001
int stat(const char *, struct stat *);
int lstat(const char *, struct stat *);
int fstat(int, struct stat *);
int fstatat(int, const char *, struct stat *, int);
int mkdir(const char *, mode_t);
int mkdirat(int, const char *, mode_t);
mode_t umask(mode_t);
int chmod(const char *, mode_t);
int fchmod(int, mode_t);
int fchmodat(int,const char *,mode_t,int);
int utimensat(int,const char *,const struct timespec [2],int);
int futimens(int,const struct timespec [2]);
#define stat64 stat
#define lstat64 lstat
#define fstat64 fstat
__END_DECLS
#endif /* _MIRAGE_SYS_STAT_H */
