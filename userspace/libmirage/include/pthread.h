#ifndef _MIRAGE_PTHREAD_H
#define _MIRAGE_PTHREAD_H
#include <stddef.h>
#include <features.h>
#include <mirage/signal-types.h>
#include <sched.h>
#include <time.h>
__BEGIN_DECLS
/* Process-private synchronization; worker creation is opt-in until
 * the guest acceptance tests pass. */
typedef unsigned long pthread_t;
typedef unsigned long pthread_key_t;
typedef struct { unsigned int state; } pthread_once_t;
#define PTHREAD_ONCE_INIT {0}
#define PTHREAD_KEYS_MAX 128
#define PTHREAD_DESTRUCTOR_ITERATIONS 4
typedef struct { unsigned int detachstate; size_t stacksize; } pthread_attr_t;
#define PTHREAD_STACK_MIN 16384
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
pthread_t pthread_self(void);
int pthread_equal(pthread_t,pthread_t);
int pthread_setaffinity_np(pthread_t,size_t,const cpu_set_t *);
int pthread_getaffinity_np(pthread_t,size_t,cpu_set_t *);
void pthread_exit(void *) __MIRAGE_NORETURN;
int pthread_key_create(pthread_key_t *,void (*)(void *));
int pthread_key_delete(pthread_key_t);
void *pthread_getspecific(pthread_key_t);
int pthread_setspecific(pthread_key_t,const void *);
int pthread_once(pthread_once_t *,void (*)(void));
/* Mirage bring-up extension: initial thread only, before creating workers. */
int mirage_pthread_enable(void);
int pthread_attr_init(pthread_attr_t *);
int pthread_attr_destroy(pthread_attr_t *);
int pthread_attr_getdetachstate(const pthread_attr_t *,int *);
int pthread_attr_setdetachstate(pthread_attr_t *,int);
int pthread_attr_getstacksize(const pthread_attr_t *,size_t *);
int pthread_attr_setstacksize(pthread_attr_t *,size_t);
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
int pthread_cond_timedwait(pthread_cond_t *,pthread_mutex_t *,const struct timespec *);
int pthread_cond_signal(pthread_cond_t *);
int pthread_cond_broadcast(pthread_cond_t *);
int pthread_sigmask(int,const sigset_t *,sigset_t *);
__END_DECLS
#endif
