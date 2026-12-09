#ifndef _MIRAGE_SYS_WAIT_H
#define _MIRAGE_SYS_WAIT_H
#include <sys/types.h>
#include <features.h>
__BEGIN_DECLS
#define WNOHANG 1
#define WIFEXITED(s) (((s)&127)==0)
#define WEXITSTATUS(s) (((s)>>8)&255)
#define WIFSIGNALED(s) (((s)&127)!=0 && ((s)&127)!=127)
#define WTERMSIG(s) ((s)&127)
pid_t wait(int *);
pid_t waitpid(pid_t,int *,int);
__END_DECLS
#endif
