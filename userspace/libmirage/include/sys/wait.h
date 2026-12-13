#ifndef _MIRAGE_SYS_WAIT_H
#define _MIRAGE_SYS_WAIT_H
#include <sys/types.h>
#include <sys/resource.h>
#include <features.h>
__BEGIN_DECLS
#define WNOHANG 1
#define WUNTRACED 2
#define WCONTINUED 8
#define WIFSTOPPED(s) (((s)&255)==127)
#define WSTOPSIG(s) (((s)>>8)&255)
#define WIFCONTINUED(s) ((s)==0xffff)
#define WIFEXITED(s) (((s)&127)==0)
#define WEXITSTATUS(s) (((s)>>8)&255)
#define WIFSIGNALED(s) (((s)&127)!=0 && ((s)&127)!=127)
#define WTERMSIG(s) ((s)&127)
#define WCOREDUMP(s) (((s)&128)!=0)
pid_t wait(int *);
pid_t waitpid(pid_t,int *,int);
pid_t wait4(pid_t,int *,int,struct rusage *);
pid_t wait3(int *,int,struct rusage *);
__END_DECLS
#endif
