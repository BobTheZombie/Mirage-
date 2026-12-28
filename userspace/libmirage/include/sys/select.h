#ifndef _MIRAGE_SYS_SELECT_H
#define _MIRAGE_SYS_SELECT_H
#include <sys/types.h>
#include <sys/time.h>
#include <mirage/abi-numbers.h>
#include <features.h>
__BEGIN_DECLS
#define FD_SETSIZE MIRAGE_OPEN_MAX
typedef struct { unsigned long bits[(MIRAGE_OPEN_MAX+63)/64]; } fd_set;
static inline void __mirage_fd_zero(fd_set *s){
    for(size_t i=0;i<sizeof(s->bits)/sizeof(s->bits[0]);i++)s->bits[i]=0;
}
static inline void __mirage_fd_set(int fd,fd_set *s){
    if(fd>=0&&fd<(int)FD_SETSIZE)s->bits[fd/64]|=1UL<<(fd%64);
}
static inline void __mirage_fd_clr(int fd,fd_set *s){
    if(fd>=0&&fd<(int)FD_SETSIZE)s->bits[fd/64]&=~(1UL<<(fd%64));
}
static inline int __mirage_fd_isset(int fd,const fd_set *s){
    return fd>=0&&fd<(int)FD_SETSIZE&&(s->bits[fd/64]&(1UL<<(fd%64)))!=0;
}
#define FD_ZERO(s) __mirage_fd_zero(s)
#define FD_SET(fd,s) __mirage_fd_set((fd),(s))
#define FD_CLR(fd,s) __mirage_fd_clr((fd),(s))
#define FD_ISSET(fd,s) __mirage_fd_isset((fd),(s))
int select(int,fd_set *,fd_set *,fd_set *,struct timeval *);
__END_DECLS
#endif
