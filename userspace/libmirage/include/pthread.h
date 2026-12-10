#ifndef _MIRAGE_PTHREAD_H
#define _MIRAGE_PTHREAD_H
#include <stddef.h>
#include <features.h>
#include <mirage/signal-types.h>
__BEGIN_DECLS
/* Bootstrap process-private synchronization. Worker creation is not yet
 * available through libc: pthread_create returns EAGAIN. */
typedef unsigned long pthread_t;
typedef unsigned int pthread_attr_t;
typedef unsigned int pthread_mutexattr_t;
typedef unsigned int pthread_condattr_t;
typedef struct { int state; } pthread_mutex_t;
typedef struct { unsigned int sequence,waiters; } pthread_cond_t;
#define PTHREAD_MUTEX_INITIALIZER {0}
#define PTHREAD_COND_INITIALIZER {0,0}
#define PTHREAD_CREATE_JOINABLE 0
#define PTHREAD_CREATE_DETACHED 1
#define PTHREAD_MUTEX_NORMAL 0
#define PTHREAD_MUTEX_DEFAULT PTHREAD_MUTEX_NORMAL
#define PTHREAD_MUTEX_ERRORCHECK 1
#define PTHREAD_MUTEX_RECURSIVE 2
#define PTHREAD_MUTEX_STALLED 0
#define PTHREAD_MUTEX_ROBUST 1
#define PTHREAD_PROCESS_PRIVATE 0
#define PTHREAD_PROCESS_SHARED 1
int pthread_create(pthread_t *,const pthread_attr_t *,void *(*)(void *),void *);
int pthread_join(pthread_t,void **);
int pthread_detach(pthread_t);
int pthread_attr_init(pthread_attr_t *);
int pthread_attr_destroy(pthread_attr_t *);
int pthread_attr_getdetachstate(const pthread_attr_t *,int *);
int pthread_attr_setdetachstate(pthread_attr_t *,int);
int pthread_mutexattr_init(pthread_mutexattr_t *);
int pthread_mutexattr_destroy(pthread_mutexattr_t *);
int pthread_mutexattr_gettype(const pthread_mutexattr_t *,int *);
int pthread_mutexattr_settype(pthread_mutexattr_t *,int);
int pthread_mutexattr_getrobust(const pthread_mutexattr_t *,int *);
int pthread_mutexattr_setrobust(pthread_mutexattr_t *,int);
int pthread_mutex_init(pthread_mutex_t *,const pthread_mutexattr_t *);
int pthread_mutex_destroy(pthread_mutex_t *);
int pthread_mutex_lock(pthread_mutex_t *);
int pthread_mutex_trylock(pthread_mutex_t *);
int pthread_mutex_unlock(pthread_mutex_t *);
int pthread_condattr_init(pthread_condattr_t *);
int pthread_condattr_destroy(pthread_condattr_t *);
int pthread_cond_init(pthread_cond_t *,const pthread_condattr_t *);
int pthread_cond_destroy(pthread_cond_t *);
int pthread_cond_wait(pthread_cond_t *,pthread_mutex_t *);
int pthread_cond_signal(pthread_cond_t *);
int pthread_cond_broadcast(pthread_cond_t *);
int pthread_sigmask(int,const sigset_t *,sigset_t *);
__END_DECLS
#endif
