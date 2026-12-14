#ifndef _MIRAGE_SYS_RESOURCE_H
#define _MIRAGE_SYS_RESOURCE_H
#include <sys/types.h>
#include <sys/time.h>
#include <stdint.h>
#include <features.h>
__BEGIN_DECLS
typedef uint64_t rlim_t;
#define RLIM_INFINITY ((rlim_t)-1)
/* All finite limits are representable in the native 64-bit rlim_t ABI.
 * Like Linux, the saved-limit sentinel values alias RLIM_INFINITY. */
#define RLIM_SAVED_CUR RLIM_INFINITY
#define RLIM_SAVED_MAX RLIM_INFINITY
struct rlimit { rlim_t rlim_cur, rlim_max; };
/* Native LP64 wait4 resource record. User CPU time is accounted;
 * system time and other resource counters are not yet metered. */
struct rusage {
    struct timeval ru_utime, ru_stime;
    long ru_maxrss, ru_ixrss, ru_idrss, ru_isrss;
    long ru_minflt, ru_majflt, ru_nswap, ru_inblock, ru_oublock;
    long ru_msgsnd, ru_msgrcv, ru_nsignals, ru_nvcsw, ru_nivcsw;
};
/* Source-compatible selector values; only NOFILE is currently supported. */
#define RLIMIT_CPU 0
#define RLIMIT_FSIZE 1
#define RLIMIT_DATA 2
#define RLIMIT_STACK 3
#define RLIMIT_CORE 4
#define RLIMIT_RSS 5
#define RLIMIT_NPROC 6
#define RLIMIT_NOFILE 7
#define RLIMIT_MEMLOCK 8
#define RLIMIT_AS 9
#define RLIMIT_LOCKS 10
#define RLIMIT_SIGPENDING 11
#define RLIMIT_MSGQUEUE 12
#define RLIMIT_NICE 13
#define RLIMIT_RTPRIO 14
#define RLIMIT_RTTIME 15
int getrlimit(int,struct rlimit *);
int setrlimit(int,const struct rlimit *);
__END_DECLS
#endif
