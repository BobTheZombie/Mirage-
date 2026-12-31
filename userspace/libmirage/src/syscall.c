#include <mirage/syscall.h>
#include <errno.h>
#include <fcntl.h>
#include <unistd.h>
#include <sys/stat.h>
#include <sys/utsname.h>
#include <sys/resource.h>
#include <utime.h>
#include <sys/time.h>
#include <sys/times.h>
#include <sys/select.h>
#include <sys/socket.h>
#include <poll.h>
#include <sys/statvfs.h>
#include <sys/vfs.h>
#include <stdio.h>
#include <time.h>
#include <stdarg.h>
#include <sys/wait.h>
#include <sys/mman.h>
#include <signal.h>
#include <sys/ioctl.h>
#include <termios.h>
#include <setjmp.h>
#include <stdlib.h>
#include <string.h>
#include <limits.h>
#include <mirage/tls.h>
#include <sched.h>
int *__errno_location(void) { return &__mirage_tls_current()->error_number; }
unsigned long mirage_syscall6(unsigned long n,unsigned long a,unsigned long b,unsigned long c,unsigned long d,unsigned long e,unsigned long f) {
    register unsigned long r10 __asm__("r10")=d, r8 __asm__("r8")=e, r9 __asm__("r9")=f;
    __asm__ volatile("syscall" : "+a"(n) : "D"(a),"S"(b),"d"(c),"r"(r10),"r"(r8),"r"(r9) : "rcx","r11","memory","cc");
    return n;
}
int mirage_error_to_errno(unsigned long n) {
    if (!(n & MIRAGE_SYSCALL_ERROR_BIT)) return 0;
    /* Also accept conventional negative errno if a trap path uses it. */
    if (n >= (unsigned long)-4095L) return (int)(0UL-n);
    switch (n & ~MIRAGE_SYSCALL_ERROR_BIT) { MIRAGE_ERROR_CASES default: return EIO; }
}
#define U(x) ((unsigned long)(x))
static long call(unsigned long n,unsigned long a,unsigned long b,unsigned long c,unsigned long d,unsigned long e,unsigned long f) {
    unsigned long result=mirage_syscall6(n,a,b,c,d,e,f);
    int err=mirage_error_to_errno(result);
    if(err) { errno=err; return -1; }
    return (long)result;
}
#define C0(n) call(MIRAGE_SYS_##n,0,0,0,0,0,0)
#define C1(n,a) call(MIRAGE_SYS_##n,U(a),0,0,0,0,0)
#define C2(n,a,b) call(MIRAGE_SYS_##n,U(a),U(b),0,0,0,0)
#define C3(n,a,b,c) call(MIRAGE_SYS_##n,U(a),U(b),U(c),0,0,0)
#define C4(n,a,b,c,d) call(MIRAGE_SYS_##n,U(a),U(b),U(c),U(d),0,0)
#define C5(n,a,b,c,d,e) call(MIRAGE_SYS_##n,U(a),U(b),U(c),U(d),U(e),0)
int sched_setaffinity(pid_t tid,size_t size,const cpu_set_t *set){return (int)C3(SCHED_SETAFFINITY,tid,size,set);}
int sched_getaffinity(pid_t tid,size_t size,cpu_set_t *set){return (int)C3(SCHED_GETAFFINITY,tid,size,set);}
int sched_getcpu(void){return (int)C0(SCHED_GETCPU);}
int sched_yield(void){return (int)C0(YIELD);}
static int do_open(int fd,const char *p,int flags,mode_t mode) {
    const int supported=O_ACCMODE|O_CREAT|O_EXCL|O_NOCTTY|O_TRUNC|O_APPEND|O_DIRECTORY|O_NOFOLLOW|O_CLOEXEC|O_NONBLOCK;
    if ((flags & ~supported) || (flags&O_ACCMODE)==O_ACCMODE) { errno=EINVAL; return -1; }
    /* Kernel applies process umask to the supplied mode for QFS creation. */
    /* Path opens never acquire a controlling terminal in Mirage. */
    return (int)C4(OPENAT,fd,p,flags&~O_NOCTTY,mode);
}
int open(const char *p,int flags,...) { mode_t m=0; if(flags&O_CREAT){va_list a;va_start(a,flags);m=va_arg(a,mode_t);va_end(a);} return do_open(AT_FDCWD,p,flags,m); }
int openat(int fd,const char *p,int flags,...) { mode_t m=0; if(flags&O_CREAT){va_list a;va_start(a,flags);m=va_arg(a,mode_t);va_end(a);} return do_open(fd,p,flags,m); }
int creat(const char *p,mode_t mode){return open(p,O_WRONLY|O_CREAT|O_TRUNC,mode);}
/* This is a fixed build-time kernel limit, not a count of currently
 * available global file descriptions. No mutable per-process rlimit yet. */
int getdtablesize(void){return (int)MIRAGE_OPEN_MAX;}
int getpagesize(void){return (int)MIRAGE_PAGE_SIZE;}
long sysconf(int name){
    switch(name){
        case _SC_PAGESIZE:return (long)MIRAGE_PAGE_SIZE;
        case _SC_OPEN_MAX:return (long)MIRAGE_OPEN_MAX;
        case _SC_CLK_TCK:return 100;
        case _SC_GETPW_R_SIZE_MAX:case _SC_GETGR_R_SIZE_MAX:return 4096;
        case _SC_TTY_NAME_MAX:return sizeof "/dev/console";
        default:errno=EINVAL;return -1;
    }
}
int getrlimit(int resource,struct rlimit *lim){
    if(resource<RLIMIT_CPU||resource>RLIMIT_RTTIME){errno=EINVAL;return -1;}
    if(!lim){errno=EFAULT;return -1;}
    if(resource!=RLIMIT_NOFILE){errno=ENOTSUP;return -1;}
    *lim=(struct rlimit){MIRAGE_OPEN_MAX,MIRAGE_OPEN_MAX};
    return 0;
}
int setrlimit(int resource,const struct rlimit *lim){
    if(resource<RLIMIT_CPU||resource>RLIMIT_RTTIME){errno=EINVAL;return -1;}
    if(!lim){errno=EFAULT;return -1;}
    if(lim->rlim_cur>lim->rlim_max){errno=EINVAL;return -1;}
    if(resource!=RLIMIT_NOFILE){errno=ENOTSUP;return -1;}
    if(lim->rlim_max>MIRAGE_OPEN_MAX){errno=EPERM;return -1;}
    if(lim->rlim_cur!=MIRAGE_OPEN_MAX||lim->rlim_max!=MIRAGE_OPEN_MAX){errno=ENOTSUP;return -1;}
    return 0;
}
int close(int fd){return (int)C1(CLOSE,fd);}
/* Blocking pipe/event/console operations park in MTSS before returning
   EAGAIN; retry after the wake, with a fresh user-buffer validation. */
static int retry_io(int fd){
    int flags=fcntl(fd,F_GETFL);
    if(flags<0)return 0;
    if(flags&O_NONBLOCK){errno=EAGAIN;return 0;}
    return 1;
}
ssize_t read(int fd,void *p,size_t n){
    for(;;){long r=C4(READ,fd,p,n,1);if(r>=0||errno!=EAGAIN||!retry_io(fd))return r;}
}
ssize_t write(int fd,const void *p,size_t n){
    for(;;){long r=C4(WRITE,fd,p,n,1);if(r>=0||errno!=EAGAIN||!retry_io(fd))return r;}
}
/* Only AF_UNIX is synchronous in the kernel. Do not expose networkd's
 * asynchronous request admission as POSIX socket success. */
int socket(int domain,int type,int protocol){
    if(domain!=AF_UNIX){errno=EAFNOSUPPORT;return -1;}
    return (int)C3(SOCKET,domain,type,protocol);
}
int socketpair(int domain,int type,int protocol,int pair[2]){
    if(domain!=AF_UNIX){errno=EAFNOSUPPORT;return -1;}
    return (int)C5(SOCKET,domain,type,protocol,1,pair);
}
int bind(int fd,const struct sockaddr *address,socklen_t len){return (int)C3(BIND,fd,address,len);}
int connect(int fd,const struct sockaddr *address,socklen_t len){return (int)C3(CONNECT,fd,address,len);}
int listen(int fd,int backlog){return (int)C2(LISTEN,fd,backlog);}
int accept(int fd,struct sockaddr *address,socklen_t *len){
    for(;;){
        int r=(int)C3(ACCEPT,fd,address,len);
        if(r>=0||errno!=EAGAIN||!retry_io(fd))return r;
        struct pollfd p={fd,POLLIN,0};
        if(poll(&p,1,-1)<0)return -1;
        if(p.revents&(POLLERR|POLLHUP|POLLNVAL)){errno=EINVAL;return -1;}
    }
}
_Static_assert(sizeof(struct msghdr)==56,"native LP64 message header");
_Static_assert(sizeof(struct cmsghdr)==16,"native control header");
_Static_assert(sizeof(struct iovec)==16,"native I/O vector");
ssize_t sendmsg(int fd,const struct msghdr *m,int flags){
    /* A second queued SCM_RIGHTS record is explicitly backpressured. */
    return C3(SENDMSG,fd,m,flags);
}
ssize_t recvmsg(int fd,struct msghdr *m,int flags){
    for(;;){
        long r=C3(RECVMSG,fd,m,flags);
        if(r>=0||errno!=EAGAIN||(flags&MSG_DONTWAIT)||!retry_io(fd))return r;
        struct pollfd p={fd,POLLIN,0};
        if(poll(&p,1,-1)<0)return -1;
        if(p.revents&(POLLERR|POLLNVAL)){errno=EINVAL;return -1;}
    }
}
ssize_t pread(int fd,void *p,size_t n,off_t o){if(o<0){errno=EINVAL;return -1;}return C4(PREAD64,fd,p,n,o);}
ssize_t pwrite(int fd,const void *p,size_t n,off_t o){if(o<0){errno=EINVAL;return -1;}return C4(PWRITE64,fd,p,n,o);}
off_t lseek(int fd,off_t o,int w){return C3(LSEEK,fd,o,w);}
int fsync(int fd){return (int)C1(FSYNC,fd);}
int fdatasync(int fd){return fsync(fd);}
void sync(void){(void)C0(SYNC);}
int ftruncate(int fd,off_t o){if(o<0){errno=EINVAL;return -1;}return (int)C2(FTRUNCATE,fd,o);}
int fstat(int fd,struct stat *s){return (int)C4(NEWFSTATAT,fd,0,s,0);}
int fstatat(int fd,const char *p,struct stat *s,int flags){
    if(!p||(flags&~AT_SYMLINK_NOFOLLOW)){errno=EINVAL;return -1;}
    /* Both current root backends return the final inode itself, without
       following symlinks. Preserve that behavior for lstat. Full stat
       symlink traversal remains a separate VFS task. */
    return (int)C4(NEWFSTATAT,fd,p,s,flags);
}
int stat(const char *p,struct stat *s){return fstatat(AT_FDCWD,p,s,0);}
int lstat(const char *p,struct stat *s){return fstatat(AT_FDCWD,p,s,AT_SYMLINK_NOFOLLOW);}
int statvfs(const char *p,struct statvfs *s){
    if(!p||!s){errno=EFAULT;return -1;}
    return (int)C3(STATVFS_TYPED,AT_FDCWD,p,s);
}
int fstatvfs(int fd,struct statvfs *s){
    if(!s){errno=EFAULT;return -1;}
    return (int)C3(STATVFS_TYPED,fd,0,s);
}
_Static_assert(sizeof(struct statvfs)==112,"typed statvfs ABI");
_Static_assert(sizeof(struct statfs)==112,"statfs ABI");
_Static_assert(offsetof(struct statfs,f_type)==offsetof(struct statvfs,f_type),"filesystem type offset");
_Static_assert(offsetof(struct statfs,f_fstypename)==offsetof(struct statvfs,f_basetype),"filesystem name offset");
int statfs(const char *p,struct statfs *s){
    if(!p||!s){errno=EFAULT;return -1;}
    return (int)C3(STATVFS_TYPED,AT_FDCWD,p,s);
}
int fstatfs(int fd,struct statfs *s){
    if(!s){errno=EFAULT;return -1;}
    return (int)C3(STATVFS_TYPED,fd,0,s);
}
int mkdirat(int fd,const char *p,mode_t m){return (int)C3(MKDIRAT,fd,p,m);}
int mkdir(const char *p,mode_t m){return mkdirat(AT_FDCWD,p,m);}
mode_t umask(mode_t mask){return (mode_t)C1(UMASK,mask);}
int fchmodat(int fd,const char *p,mode_t m,int flags){
    if(flags){errno=ENOTSUP;return -1;}
    return (int)C4(FCHMODAT,fd,p,m,0);
}
int chmod(const char *p,mode_t m){return fchmodat(AT_FDCWD,p,m,0);}
int fchmod(int fd,mode_t m){return (int)C2(FCHMOD,fd,m);}
int fchown(int fd,uid_t uid,gid_t gid){
    if((uid>UINT16_MAX && uid!=(uid_t)-1)||(gid>UINT16_MAX && gid!=(gid_t)-1)){
        errno=EINVAL;return -1;
    }
    return (int)C3(FCHOWN,fd,uid,gid);
}
int fchownat(int fd,const char *p,uid_t uid,gid_t gid,int flags){
    if(!p||(flags&~AT_SYMLINK_NOFOLLOW)){errno=EINVAL;return -1;}
    /* The kernel accepts concrete 16-bit IDs. No truncation or ignored flags. */
    if(flags||uid>UINT16_MAX||gid>UINT16_MAX){errno=ENOTSUP;return -1;}
    return (int)C5(FCHOWNAT,fd,p,uid,gid,0);
}
int chown(const char *p,uid_t uid,gid_t gid){return fchownat(AT_FDCWD,p,uid,gid,0);}
int lchown(const char *p,uid_t uid,gid_t gid){return fchownat(AT_FDCWD,p,uid,gid,AT_SYMLINK_NOFOLLOW);}
int unlinkat(int fd,const char *p,int flags){if(flags&~AT_REMOVEDIR){errno=EINVAL;return -1;}return (int)C3(UNLINKAT,fd,p,flags);}
int unlink(const char *p){return unlinkat(AT_FDCWD,p,0);}
int rmdir(const char *p){return unlinkat(AT_FDCWD,p,AT_REMOVEDIR);}
int renameat(int afd,const char *a,int bfd,const char *b){return (int)C5(RENAMEAT2,afd,a,bfd,b,0);}
int rename(const char *a,const char *b){return renameat(AT_FDCWD,a,AT_FDCWD,b);}
int linkat(int afd,const char *a,int bfd,const char *b,int flags){if(flags&~AT_SYMLINK_FOLLOW){errno=EINVAL;return -1;}return (int)C5(LINKAT,afd,a,bfd,b,flags);}
int link(const char *a,const char *b){return linkat(AT_FDCWD,a,AT_FDCWD,b,0);}
int symlinkat(const char *a,int fd,const char *b){return (int)C3(SYMLINKAT,a,fd,b);}
int symlink(const char *a,const char *b){return symlinkat(a,AT_FDCWD,b);}
ssize_t readlinkat(int fd,const char *p,char *b,size_t n){return C4(READLINKAT,fd,p,b,n);}
ssize_t readlink(const char *p,char *b,size_t n){return readlinkat(AT_FDCWD,p,b,n);}
int truncate(const char *p,off_t n){if(n<0){errno=EINVAL;return -1;}int fd=open(p,O_WRONLY);if(fd<0)return -1;int r=ftruncate(fd,n),saved=errno;int c=close(fd);if(r<0){errno=saved;return -1;}return c;}
int fcntl(int fd,int cmd,...){
    int arg=0;
    switch(cmd){
    case F_GETFD:case F_GETFL:break;
    case F_DUPFD:case F_DUPFD_CLOEXEC:case F_SETFD:case F_SETFL:{va_list a;va_start(a,cmd);arg=va_arg(a,int);va_end(a);break;}
    default:errno=ENOTSUP;return -1;
    }
    return (int)C3(FCNTL,fd,cmd,arg);
}
int remove(const char *p){if(unlink(p)==0)return 0; if(errno==EISDIR)return rmdir(p);return -1;}
int chdir(const char *p){return (int)C1(CHDIR,p);}
int chroot(const char *p){return (int)C1(CHROOT,p);}
int fchdir(int fd){return (int)C1(FCHDIR,fd);}
char *getcwd(char *p,size_t n){
    int allocated=0;
    if(!p){if(!n)n=PATH_MAX;p=malloc(n);if(!p)return 0;allocated=1;}
    else if(!n){errno=EINVAL;return 0;}
    if(C2(GETCWD,p,n)>=0)return p;
    int e=errno;if(e==EINVAL)e=ERANGE;
    if(allocated)free(p);
    errno=e;return 0;
}
int access(const char *p,int m){return (int)C4(FACCESSAT,AT_FDCWD,p,m,0);}
/* Report only established limits. An indeterminate value is -1 without
 * changing errno; invalid selectors or objects set errno. The native VFS
 * enforces MAX_COMPONENT_BYTES=32 and MAX_PATH_BYTES=128 (plus NUL). */
static long pathconf_limit(int name){
    switch(name){
    case _PC_NAME_MAX:return NAME_MAX;
    case _PC_PATH_MAX:return PATH_MAX;
    case _PC_NO_TRUNC:return 1;
    case _PC_VDISABLE:return 0;
    case _PC_LINK_MAX:case _PC_MAX_CANON:case _PC_MAX_INPUT:
    case _PC_PIPE_BUF:case _PC_CHOWN_RESTRICTED:case _PC_SYNC_IO:
    case _PC_ASYNC_IO:case _PC_PRIO_IO:case _PC_SOCK_MAXBUF:
    case _PC_FILESIZEBITS:case _PC_REC_INCR_XFER_SIZE:
    case _PC_REC_MAX_XFER_SIZE:case _PC_REC_MIN_XFER_SIZE:
    case _PC_REC_XFER_ALIGN:case _PC_ALLOC_SIZE_MIN:
    case _PC_SYMLINK_MAX:case _PC_2_SYMLINKS:
        return -1;
    default:errno=EINVAL;return -1;
    }
}
long pathconf(const char *p,int name){
    if(!p){errno=EFAULT;return -1;}
    struct stat st;
    int saved=errno;
    if(stat(p,&st)<0)return -1;
    errno=saved;
    return pathconf_limit(name);
}
long fpathconf(int fd,int name){
    int saved=errno;
    /* F_GETFD also validates non-filesystem descriptors such as pipes. */
    if(fcntl(fd,F_GETFD)<0)return -1;
    errno=saved;
    return pathconf_limit(name);
}
int dup(int fd){return (int)C1(DUP,fd);}
int dup2(int a,int b){return (int)C2(DUP2,a,b);}
int pipe2(int p[2],int flags){if(flags&~(O_CLOEXEC|O_NONBLOCK)){errno=EINVAL;return -1;}return (int)C2(PIPE2,p,flags);}
int pipe(int p[2]){return pipe2(p,0);}
pid_t getpid(void){return (pid_t)C0(GETPID);}
pid_t getppid(void){return (pid_t)C0(GETPPID);}
_Static_assert(sizeof(struct utsname)==5*(MIRAGE_HOST_NAME_MAX+1),"native uname ABI");
_Static_assert(HOST_NAME_MAX==MIRAGE_HOST_NAME_MAX,"hostname limit ABI");
int uname(struct utsname *name){
    if(!name){errno=EFAULT;return -1;}
    return (int)C1(UNAME,name);
}
int gethostname(char *name,size_t size){
    if(!name){errno=EFAULT;return -1;}
    struct utsname info;
    if(uname(&info)<0)return -1;
    size_t n=strlen(info.nodename)+1;
    if(n>size){errno=ENAMETOOLONG;return -1;}
    memcpy(name,info.nodename,n);
    return 0;
}
int sethostname(const char *name,size_t size){
    if(size>HOST_NAME_MAX){errno=EINVAL;return -1;}
    if(!name&&size){errno=EFAULT;return -1;}
    int result=(int)C2(SETHOSTNAME,name,size);
    if(result<0&&errno==EACCES)errno=EPERM;
    return result;
}
uid_t getuid(void){return (uid_t)C0(GETUID);}
uid_t geteuid(void){return (uid_t)C0(GETEUID);}
gid_t getgid(void){return (gid_t)C0(GETGID);}
gid_t getegid(void){return getgid();}
int getgroups(int n,gid_t groups[]){
    if(n<0||(!groups&&n)){errno=EINVAL;return -1;}
    return (int)C2(GETGROUPS,n,groups);
}
int setuid(uid_t u){return (int)C1(SETUID,u);}
int setgid(gid_t g){return (int)C1(SETGID,g);}
int clock_getres(clockid_t id,struct timespec *t){return (int)C2(CLOCK_GETRES,id,t);}
int clock_gettime(clockid_t id,struct timespec *t){if(!t){errno=EFAULT;return -1;}if(id!=CLOCK_MONOTONIC&&id!=CLOCK_REALTIME){errno=EINVAL;return -1;}return (int)C2(CLOCK_GETTIME,id,t);}
/* Timer-backed sleep: do not use wall time or spin. The underlying
 * sleep syscall still has incomplete signal interruption semantics. */
int nanosleep(const struct timespec *req,struct timespec *rem){
    if(!req){errno=EFAULT;return -1;}
    if(req->tv_sec<0||req->tv_nsec<0||req->tv_nsec>=1000000000L){errno=EINVAL;return -1;}
    if(!req->tv_sec&&!req->tv_nsec)return 0;
    return (int)C2(NANOSLEEP,req,rem);
}
clock_t times(struct tms *buf){return (clock_t)C1(TIMES,buf);}
clock_t clock(void){
    struct tms buf;
    if(times(&buf)==(clock_t)-1)return (clock_t)-1;
    if(buf.tms_utime>LONG_MAX/(CLOCKS_PER_SEC/100)-buf.tms_stime)return (clock_t)-1;
    return (buf.tms_utime+buf.tms_stime)*(CLOCKS_PER_SEC/100);
}
unsigned alarm(unsigned seconds){long result=C1(ALARM,seconds);return result<0?0:(unsigned)result;}
unsigned sleep(unsigned seconds){
    struct timespec req={(time_t)seconds,0},rem={0,0};
    if(nanosleep(&req,&rem)==0)return 0;
    if(errno==EINTR)return (unsigned)(rem.tv_sec+(rem.tv_nsec!=0));
    return seconds;
}
static int remaining(const struct timespec *start,const struct timespec *duration,struct timespec *left){
    struct timespec now;
    if(clock_gettime(CLOCK_MONOTONIC,&now)<0)return -1;
    time_t sec=now.tv_sec-start->tv_sec;
    long ns=now.tv_nsec-start->tv_nsec;
    if(ns<0){--sec;ns+=1000000000L;}
    if(sec<0){errno=EIO;return -1;}
    if(sec>duration->tv_sec||(sec==duration->tv_sec&&ns>=duration->tv_nsec)){
        *left=(struct timespec){0,0};return 0;
    }
    left->tv_sec=duration->tv_sec-sec;left->tv_nsec=duration->tv_nsec-ns;
    if(left->tv_nsec<0){--left->tv_sec;left->tv_nsec+=1000000000L;}
    return 1;
}
static int poll_scan(struct pollfd *fds,nfds_t n){
    int ready=0;
    for(nfds_t i=0;i<n;i++){
        fds[i].revents=0;
        if(fds[i].fd<0)continue;
        /* One aligned record avoids the kernel's current contiguous
           user-buffer requirement across a page boundary. */
        _Alignas(8) struct pollfd item=fds[i];
        if(C3(POLL,&item,1,0)<0)return -1;
        fds[i].revents=item.revents;
        if(item.revents)++ready;
    }
    return ready;
}
/* Re-scan after bounded scheduler-backed sleeps: the current raw
 * blocking poll syscall does not perform a post-wake readiness scan. */
static int poll_wait(struct pollfd *fds,nfds_t n,const struct timespec *duration){
    struct timespec start={0,0},left;
    int timed=duration!=0;
    if(timed&&clock_gettime(CLOCK_MONOTONIC,&start)<0)return -1;
    for(;;){
        int r=poll_scan(fds,n);
        if(r|| (timed&&!duration->tv_sec&&!duration->tv_nsec))return r;
        struct timespec pause={0,10000000L};
        if(timed){
            int more=remaining(&start,duration,&left);
            if(more<=0)return more;
            if(!n)pause=left;
            else if(!left.tv_sec&&left.tv_nsec<pause.tv_nsec)pause=left;
        }
        if(nanosleep(&pause,0)<0)return -1;
    }
}
int poll(struct pollfd *fds,nfds_t n,int timeout){
    if(n>MIRAGE_OPEN_MAX){errno=EINVAL;return -1;}
    if(n&&!fds){errno=EFAULT;return -1;}
    struct timespec duration={0,0};
    if(timeout>=0){duration.tv_sec=timeout/1000;duration.tv_nsec=(timeout%1000)*1000000L;}
    return poll_wait(fds,n,timeout<0?0:&duration);
}
int select(int nfds,fd_set *rd,fd_set *wr,fd_set *ex,struct timeval *tv){
    if(nfds<0||nfds>(int)FD_SETSIZE){errno=EINVAL;return -1;}
    struct timespec duration={0,0};
    if(tv){
        if(tv->tv_sec<0||tv->tv_usec<0||tv->tv_usec>=1000000L){errno=EINVAL;return -1;}
        duration.tv_sec=tv->tv_sec;duration.tv_nsec=tv->tv_usec*1000L;
    }
    struct pollfd fds[FD_SETSIZE];nfds_t n=0;
    for(int i=0;i<nfds;i++){
        short events=0;
        if(rd&&FD_ISSET(i,rd))events|=POLLIN;
        if(wr&&FD_ISSET(i,wr))events|=POLLOUT;
        if(ex&&FD_ISSET(i,ex))events|=POLLPRI;
        if(events){
            if(fcntl(i,F_GETFD)<0){errno=EBADF;return -1;}
            fds[n++]=(struct pollfd){i,events,0};
        }
    }
    /* Ignore unrequested readiness (e.g. HUP on an exception-only fd)
       rather than returning an early zero. */
    struct timespec start={0,0},left=duration;
    if(tv&&clock_gettime(CLOCK_MONOTONIC,&start)<0)return -1;
    for(;;){
        int r=poll_scan(fds,n);if(r<0)return -1;
        fd_set rout,wout,eout;FD_ZERO(&rout);FD_ZERO(&wout);FD_ZERO(&eout);
        int count=0;
        for(nfds_t i=0;i<n;i++){
            int fd=fds[i].fd;short ev=fds[i].events,rev=fds[i].revents;
            if(rev&POLLNVAL){errno=EBADF;return -1;}
            if((ev&POLLIN)&&(rev&(POLLIN|POLLHUP|POLLERR))){FD_SET(fd,&rout);++count;}
            if((ev&POLLOUT)&&(rev&(POLLOUT|POLLERR))){FD_SET(fd,&wout);++count;}
            if((ev&POLLPRI)&&(rev&POLLPRI)){FD_SET(fd,&eout);++count;}
        }
        if(tv){
            int more=remaining(&start,&duration,&left);
            if(more<0)return -1;
        }
        if(count||(tv&&!left.tv_sec&&!left.tv_nsec)){
            if(rd)*rd=rout;
            if(wr)*wr=wout;
            if(ex)*ex=eout;
            /* POSIX permits leaving the timeout unchanged. */
            return count;
        }
        struct timespec pause={0,10000000L};
        if(tv){
            if(!n)pause=left;
            else if(!left.tv_sec&&left.tv_nsec<pause.tv_nsec)pause=left;
        }
        if(nanosleep(&pause,0)<0)return -1;
    }
}
int utimensat(int fd,const char *path,const struct timespec times[2],int flags){
    if(!path||(flags&~AT_SYMLINK_NOFOLLOW)){errno=EINVAL;return -1;}
    return (int)C4(UTIMENSAT,fd,path,times,flags);
}
int futimens(int fd,const struct timespec times[2]){
    return (int)C4(UTIMENSAT,fd,0,times,0);
}
int utime(const char *path,const struct utimbuf *times){
    if(!times)return utimensat(AT_FDCWD,path,0,0);
    struct timespec t[2]={{times->actime,0},{times->modtime,0}};
    return utimensat(AT_FDCWD,path,t,0);
}
int gettimeofday(struct timeval *tv,void *tz){
    /* No timezone ABI; realtime comes from the kernel RTC anchor. */
    if(!tv||tz){errno=EINVAL;return -1;}
    struct timespec t;
    if(clock_gettime(CLOCK_REALTIME,&t)<0)return -1;
    tv->tv_sec=t.tv_sec;tv->tv_usec=t.tv_nsec/1000;
    return 0;
}
void _exit(int status){(void)C1(EXIT,status);for(;;)(void)C0(YIELD);}


pid_t fork(void){int e=__mirage_pthread_fork_prepare();if(e){errno=e;return -1;}return (pid_t)C0(FORK);}
pid_t wait4(pid_t pid,int *status,int options,struct rusage *usage){
    if(options & ~(WNOHANG|WUNTRACED|WCONTINUED)){errno=EINVAL;return -1;}
    for(;;){
        long r=C4(WAIT4,pid,status,options,usage);
        if(r<0){
            /* QueueEmpty is returned ONLY after a blocking child wait has
               been registered. The kernel wakes us to collect the report. */
            if(errno==EAGAIN && !(options&WNOHANG))continue;
            if(errno==ESRCH)errno=ECHILD;
            return -1;
        }
        return (pid_t)r;
    }
}
_Static_assert(sizeof(struct rusage)==144,"native LP64 rusage ABI");
pid_t wait3(int *status,int options,struct rusage *usage){return wait4(-1,status,options,usage);}
pid_t waitpid(pid_t pid,int *status,int options){return wait4(pid,status,options,0);}
pid_t wait(int *status){return waitpid(-1,status,0);}

void *mmap(void *address,size_t length,int prot,int flags,int fd,off_t offset){
    if(address || !length || (flags!=(MAP_PRIVATE|MAP_ANONYMOUS)&&flags!=(MAP_SHARED|MAP_ANONYMOUS)) || fd!=-1 || offset!=0 ||
       (prot!=PROT_READ && prot!=(PROT_READ|PROT_WRITE))){errno=EINVAL;return MAP_FAILED;}
    long r=C3(USER_MAP,length,prot,(flags&MAP_SHARED)!=0);
    return r<0?MAP_FAILED:(void*)r;
}
int munmap(void *address,size_t length){return (int)C2(USER_UNMAP,address,length);}

int execve(const char *path,char *const argv[],char *const envp[]){return (int)call(MIRAGE_SYS_EXECVE,U(path),U(argv),U(envp),0,0,0);}
int execv(const char *path,char *const argv[]){return execve(path,argv,environ);}
/* POSIX execvp search: explicit paths are never searched, empty PATH
 * components mean cwd, and EACCES wins over ordinary missing entries. */
static int exec_candidate(const char *path,char *const argv[]){
    execv(path,argv);
    if(errno!=ENOEXEC)return -1;
    /* POSIX text-file fallback, using the installed native shell. */
    char *args[MIRAGE_MAX_EXEC_ARGS+1];size_t i=1,n=2;
    args[0]=(char *)"/bin/sh";args[1]=(char *)path;
    if(argv && argv[0])while(argv[i]){
        if(n>=MIRAGE_MAX_EXEC_ARGS){errno=E2BIG;return -1;}
        args[n++]=argv[i++];
    }
    args[n]=0;
    return execv(args[0],args);
}
int execvp(const char *file,char *const argv[]){
    if(!file||!*file){errno=ENOENT;return -1;}
    if(strchr(file,'/'))return exec_candidate(file,argv);
    const char *p=getenv("PATH");if(!p)p="/usr/bin:/bin";
    size_t flen=strlen(file);int denied=0,too_long=0;
    do{
        const char *end=strchr(p,':');size_t len=end?(size_t)(end-p):strlen(p);
        if(flen>=PATH_MAX||len>=PATH_MAX||len+(len?1:0)+flen>=PATH_MAX)too_long=1;
        else{
            char candidate[PATH_MAX];size_t pos=0;
            if(len){memcpy(candidate,p,len);pos=len;candidate[pos++]='/';}
            memcpy(candidate+pos,file,flen+1);
            exec_candidate(candidate,argv);
            if(errno==EACCES)denied=1;
            else if(errno!=ENOENT&&errno!=ENOTDIR)return -1;
        }
        if(!end)break;
        p=end+1;
    }while(1);
    errno=denied?EACCES:too_long?ENAMETOOLONG:ENOENT;return -1;
}
/* Build the null-terminated vector without allocating heap storage.
 * The va_list remains positioned after the sentinel for execle's envp. */
static int exec_list(char *argv[MIRAGE_MAX_EXEC_ARGS+1],const char *arg,va_list *ap){
    size_t n=0;
    while(arg){
        if(n>=MIRAGE_MAX_EXEC_ARGS){errno=E2BIG;return -1;}
        argv[n++]=(char *)arg;
        arg=va_arg(*ap,char *);
    }
    argv[n]=NULL;
    return 0;
}
int execl(const char *path,const char *arg,...){
    char *argv[MIRAGE_MAX_EXEC_ARGS+1];
    va_list ap;va_start(ap,arg);
    int result=exec_list(argv,arg,&ap);
    va_end(ap);
    return result<0?-1:execv(path,argv);
}
int execle(const char *path,const char *arg,...){
    char *argv[MIRAGE_MAX_EXEC_ARGS+1];
    va_list ap;va_start(ap,arg);
    int result=exec_list(argv,arg,&ap);
    char *const *envp=result<0?NULL:va_arg(ap,char *const *);
    va_end(ap);
    return result<0?-1:execve(path,argv,envp);
}
int execlp(const char *file,const char *arg,...){
    char *argv[MIRAGE_MAX_EXEC_ARGS+1];
    va_list ap;va_start(ap,arg);
    int result=exec_list(argv,arg,&ap);
    va_end(ap);
    return result<0?-1:execvp(file,argv);
}
int setpgid(pid_t pid,pid_t group){return (int)C2(SETPGID,pid,group);}
pid_t setsid(void){return (pid_t)C0(SETSID);}
int kill(pid_t pid,int sig){return (int)C2(KILL,pid,sig);}
int raise(int sig){return kill(getpid(),sig);}
/* The handler RET enters the trampoline at a non-C-call stack alignment. */
extern void __mirage_signal_restorer(void) __attribute__((noreturn));
_Static_assert(MIRAGE_SYS_RT_SIGRETURN==143,"signal restorer ABI");
int sigaction(int sig,const struct sigaction *act,struct sigaction *old){
    return (int)C4(RT_SIGACTION,sig,act,old,__mirage_signal_restorer);
}
int sigprocmask(int how,const sigset_t *set,sigset_t *old){return (int)C3(RT_SIGPROCMASK,how,set,old);}
int sigsuspend(const sigset_t *mask){if(!mask){errno=EFAULT;return -1;}return (int)C1(RT_SIGSUSPEND,mask);}
int sigemptyset(sigset_t *set){if(!set){errno=EINVAL;return -1;}*set=0;return 0;}
int sigfillset(sigset_t *set){if(!set){errno=EINVAL;return -1;}*set=~0UL;return 0;}
int sigaddset(sigset_t *set,int sig){if(!set||sig<1||sig>64){errno=EINVAL;return -1;}*set|=1UL<<(sig-1);return 0;}
int sigdelset(sigset_t *set,int sig){if(!set||sig<1||sig>64){errno=EINVAL;return -1;}*set&=~(1UL<<(sig-1));return 0;}
int sigismember(const sigset_t *set,int sig){if(!set||sig<1||sig>64){errno=EINVAL;return -1;}return !!(*set&(1UL<<(sig-1)));}
sighandler_t signal(int sig,sighandler_t handler){struct sigaction a={handler,0,0},old;if(sigaction(sig,&a,&old))return SIG_ERR;return old.sa_handler;}
int isatty(int fd){if(C3(IOCTL,fd,0x6d01,0)==0)return 1;if(errno==EINVAL)errno=ENOTTY;return 0;}
/* All native console descriptors name the same kernel console device.
 * The existing identity ioctl tests the open description, not the fd number. */
int ttyname_r(int fd,char *buf,size_t size){
    static const char name[]="/dev/console";
    int saved=errno;
    if(!isatty(fd)){int e=errno;errno=saved;return e;}
    if(size<sizeof name)return ERANGE;
    if(!buf)return EINVAL;
    memcpy(buf,name,sizeof name);
    return 0;
}
char *ttyname(int fd){
    char *name=__mirage_tls_current()->tty_name;
    int e=ttyname_r(fd,name,sizeof "/dev/console");
    if(e){errno=e;return NULL;}
    return name;
}
pid_t tcgetpgrp(int fd){int p=0;return C3(IOCTL,fd,0x540f,&p)<0?-1:p;}
int tcsetpgrp(int fd,pid_t p){return (int)C3(IOCTL,fd,0x5410,&p);}

pid_t getpgid(pid_t pid){return (pid_t)C1(GETPGID,pid);}
pid_t getpgrp(void){return getpgid(0);}
int ioctl(int fd,unsigned long request,...){
    /* Only pointer-argument ioctl requests are supported by this C ABI. */
    va_list a;va_start(a,request);void *p=va_arg(a,void *);va_end(a);
    return (int)C3(IOCTL,fd,request,p);
}

_Static_assert(sizeof(struct termios)==56,"Mirage termios ABI");
int tcgetattr(int fd,struct termios *t){return ioctl(fd,TCGETS,t);}
int tcsetattr(int fd,int action,const struct termios *t){
    if(action!=TCSANOW && action!=TCSADRAIN && action!=TCSAFLUSH){errno=EINVAL;return -1;}
    return (int)C3(IOCTL,fd,TCSETS+action,t);
}
void cfmakeraw(struct termios *t){t->c_iflag=0;t->c_oflag=0;t->c_lflag=0;t->c_cflag=CS8|CREAD;t->c_cc[VMIN]=1;t->c_cc[VTIME]=0;}
speed_t cfgetispeed(const struct termios *t){return t->c_ispeed;}
speed_t cfgetospeed(const struct termios *t){return t->c_ospeed;}
/* Change the userspace struct only; TCSETS validates the actual mode. */
int cfsetispeed(struct termios *t,speed_t speed){if(speed>B38400){errno=EINVAL;return -1;}t->c_ispeed=speed==B0?t->c_ospeed:speed;return 0;}
int cfsetospeed(struct termios *t,speed_t speed){if(speed>B38400){errno=EINVAL;return -1;}t->c_ospeed=speed;return 0;}

void __mirage_sigsetjmp_mask(sigjmp_buf env,int save){
    env[8]=!!save;env[9]=0;
    long depth=C0(SIGDEPTH);if(depth<0)abort();env[10]=(unsigned long)depth;
    if(save && sigprocmask(SIG_SETMASK,0,&env[9])<0)abort();
}
void siglongjmp(sigjmp_buf env,int value){
    (void)C2(SIGLONGJMP,env,value);
    /* The successful syscall replaces the saved ring-3 return context. */
    abort();
}

_Static_assert(sizeof(stack_t)==24,"native stack_t ABI");
int sigaltstack(const stack_t *ss,stack_t *old){return (int)C2(SIGALTSTACK,ss,old);}
