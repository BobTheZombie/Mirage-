#ifndef _MIRAGE_UNISTD_H
#define _MIRAGE_UNISTD_H
#include <sys/types.h>
#include <getopt.h>
#include <features.h>
__BEGIN_DECLS
#define STDIN_FILENO 0
#define STDOUT_FILENO 1
#define STDERR_FILENO 2
#define SEEK_SET 0
#define SEEK_CUR 1
#define SEEK_END 2
#define F_OK 0
#define X_OK 1
#define W_OK 2
#define R_OK 4
/* Native pathconf selectors, independent of the Linux/glibc ABI. */
#define _PC_LINK_MAX 0
#define _PC_MAX_CANON 1
#define _PC_MAX_INPUT 2
#define _PC_NAME_MAX 3
#define _PC_PATH_MAX 4
#define _PC_PIPE_BUF 5
#define _PC_CHOWN_RESTRICTED 6
#define _PC_NO_TRUNC 7
#define _PC_VDISABLE 8
#define _PC_SYNC_IO 9
#define _PC_ASYNC_IO 10
#define _PC_PRIO_IO 11
#define _PC_SOCK_MAXBUF 12
#define _PC_FILESIZEBITS 13
#define _PC_REC_INCR_XFER_SIZE 14
#define _PC_REC_MAX_XFER_SIZE 15
#define _PC_REC_MIN_XFER_SIZE 16
#define _PC_REC_XFER_ALIGN 17
#define _PC_ALLOC_SIZE_MIN 18
#define _PC_SYMLINK_MAX 19
#define _PC_2_SYMLINKS 20
int getentropy(void *,size_t);
long pathconf(const char *,int);
long fpathconf(int,int);
extern char **environ;
ssize_t read(int, void *, size_t);
ssize_t write(int, const void *, size_t);
ssize_t pread(int, void *, size_t, off_t);
ssize_t pwrite(int, const void *, size_t, off_t);
off_t lseek(int, off_t, int);
int close(int);
int getdtablesize(void);
int getpagesize(void);
int gethostname(char *,size_t);
int sethostname(const char *,size_t);
/* Native sysconf selectors; only the fixed, implemented limits below. */
#define _SC_PAGESIZE 0
#define _SC_PAGE_SIZE _SC_PAGESIZE
#define _SC_OPEN_MAX 1
#define _SC_CLK_TCK 2
#define _SC_GETPW_R_SIZE_MAX 3
#define _SC_GETGR_R_SIZE_MAX 4
#define _SC_TTY_NAME_MAX 5
unsigned sleep(unsigned);
unsigned alarm(unsigned);
long sysconf(int);
int fsync(int);
int fdatasync(int);
void sync(void);
int ftruncate(int, off_t);
int unlink(const char *);
int link(const char *,const char *);
int linkat(int,const char *,int,const char *,int);
int symlink(const char *,const char *);
int symlinkat(const char *,int,const char *);
ssize_t readlink(const char *,char *,size_t);
ssize_t readlinkat(int,const char *,char *,size_t);
int truncate(const char *,off_t);
int unlinkat(int, const char *, int);
int rmdir(const char *);
int chdir(const char *);
int chroot(const char *);
int fchdir(int);
char *getcwd(char *, size_t);
int access(const char *, int);
int dup(int);
int dup2(int,int);
int pipe(int [2]);
int pipe2(int [2],int);
pid_t getpid(void);
pid_t fork(void);
int execve(const char *,char *const [],char *const []);
int execv(const char *,char *const []);
int execvp(const char *,char *const []);
int execl(const char *,const char *,...);
int execle(const char *,const char *,...);
int execlp(const char *,const char *,...);
int getgroups(int,gid_t []);
int setpgid(pid_t,pid_t);
pid_t setsid(void);
pid_t getpgid(pid_t);
pid_t getpgrp(void);
int isatty(int);
char *ttyname(int);
int ttyname_r(int,char *,size_t);
pid_t tcgetpgrp(int);
int tcsetpgrp(int,pid_t);
pid_t getppid(void);
uid_t getuid(void);
uid_t geteuid(void);
gid_t getgid(void);
gid_t getegid(void);
int fchown(int,uid_t,gid_t);
int fchownat(int,const char *,uid_t,gid_t,int);
int chown(const char *,uid_t,gid_t);
int lchown(const char *,uid_t,gid_t);
int setuid(uid_t);
int setgid(gid_t);
void _exit(int) __MIRAGE_NORETURN;
#define pread64 pread
#define pwrite64 pwrite
#define lseek64 lseek
#define ftruncate64 ftruncate
__END_DECLS
#endif /* _MIRAGE_UNISTD_H */
