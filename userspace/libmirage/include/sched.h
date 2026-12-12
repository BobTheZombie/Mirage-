#ifndef _MIRAGE_SCHED_H
#define _MIRAGE_SCHED_H
#include <stddef.h>
#include <sys/types.h>
#include <features.h>
__BEGIN_DECLS
#define CPU_SETSIZE 256
typedef struct { unsigned long __bits[4]; } cpu_set_t;
static inline void CPU_ZERO(cpu_set_t *s){for(unsigned i=0;i<4;i++)s->__bits[i]=0;}
static inline void CPU_SET(int cpu,cpu_set_t *s){if(cpu>=0&&cpu<CPU_SETSIZE)s->__bits[(unsigned)cpu/64]|=1UL<<((unsigned)cpu%64);}
static inline void CPU_CLR(int cpu,cpu_set_t *s){if(cpu>=0&&cpu<CPU_SETSIZE)s->__bits[(unsigned)cpu/64]&=~(1UL<<((unsigned)cpu%64));}
static inline int CPU_ISSET(int cpu,const cpu_set_t *s){return cpu>=0&&cpu<CPU_SETSIZE&&(s->__bits[(unsigned)cpu/64]&(1UL<<((unsigned)cpu%64)))!=0;}
static inline int CPU_COUNT(const cpu_set_t *s){int n=0;for(unsigned i=0;i<4;i++){unsigned long b=s->__bits[i];while(b){b&=b-1;n++;}}return n;}
int sched_setaffinity(pid_t,size_t,const cpu_set_t *);
int sched_getaffinity(pid_t,size_t,cpu_set_t *);
int sched_getcpu(void);
int sched_yield(void);
__END_DECLS
#endif
