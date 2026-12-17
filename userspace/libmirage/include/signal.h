#ifndef _MIRAGE_SIGNAL_H
#define _MIRAGE_SIGNAL_H
#include <sys/types.h>
#include <features.h>
#include <mirage/signal-types.h>
__BEGIN_DECLS
typedef int sig_atomic_t;
typedef void (*sighandler_t)(int);
#define SIG_DFL ((sighandler_t)0)
#define SIG_IGN ((sighandler_t)1)
#define SIG_ERR ((sighandler_t)-1)
#define SIGHUP 1
#define SIGINT 2
#define SIGQUIT 3
#define SIGILL 4
#define SIGABRT 6
#define SIGBUS 7
#define SIGFPE 8
#define SIGKILL 9
#define SIGUSR1 10
#define SIGSEGV 11
#define SIGUSR2 12
#define SIGPIPE 13
#define SIGALRM 14
#define SIGTERM 15
#define SIGCHLD 17
#define SIGCONT 18
#define SIGSTOP 19
#define SIGTSTP 20
#define SIGTTIN 21
#define SIGTTOU 22
/* One past the highest signal number representable in sigset_t. */
#define NSIG 65
#define SIG_BLOCK 0
#define SIG_UNBLOCK 1
#define SIG_SETMASK 2
/* Native one-argument signal handlers. */
#define SA_NOCLDSTOP 1UL
#define SA_ONSTACK 0x08000000UL
/* Source compatibility for programs that test !SA_RESTART and retry EINTR.
 * The kernel currently interrupts blocking calls rather than restarting them.
 * Use the zero-valued portability fallback, not an unsupported ABI flag.
 * A nonzero SA_RESTART requires real kernel restart semantics. */
#define SA_RESTART 0UL
#define SA_NODEFER 0x40000000UL
#define SA_RESETHAND 0x80000000UL
#define SS_ONSTACK 1
#define SS_DISABLE 2
#define MINSIGSTKSZ 8192
#define SIGSTKSZ 32768
typedef struct {void *ss_sp;int ss_flags;size_t ss_size;} stack_t;
int sigaltstack(const stack_t *,stack_t *);
struct sigaction { sighandler_t sa_handler; sigset_t sa_mask; unsigned long sa_flags; };
int sigaction(int,const struct sigaction *,struct sigaction *);
int sigprocmask(int,const sigset_t *,sigset_t *);
int sigsuspend(const sigset_t *);
int sigwait(const sigset_t *,int *);
int pthread_sigmask(int,const sigset_t *,sigset_t *);
int sigemptyset(sigset_t *);
int sigfillset(sigset_t *);
int sigaddset(sigset_t *,int);
int sigdelset(sigset_t *,int);
int sigismember(const sigset_t *,int);
sighandler_t signal(int,sighandler_t);
int kill(pid_t,int);
int raise(int);
__END_DECLS
#endif
