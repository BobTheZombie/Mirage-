/* Native process-private futex synchronization. No host pthread dependency. */
#include <pthread.h>
#include <signal.h>
#include <errno.h>
#include <limits.h>
#include <mirage/syscall.h>
_Static_assert(sizeof(int)==4,"futex word ABI");
_Static_assert(sizeof(sigset_t)==8,"signal mask ABI");

static int futex(void *word,unsigned long op,unsigned int value){
    unsigned long raw=mirage_syscall6(MIRAGE_SYS_FUTEX,(unsigned long)word,op|0x80,value,0,0,0);
    return mirage_error_to_errno(raw);
}

/* Do not start raw clone workers until the SDK has thread exit/join, TLS
 * and thread-safe allocator/stdio state. Resource exhaustion is a
 * documented pthread_create failure; sort handles this by sorting serially. */
int pthread_create(pthread_t *t,const pthread_attr_t *a,void *(*fn)(void *),void *p){
    (void)t;(void)a;(void)fn;(void)p;return EAGAIN;
}
int pthread_join(pthread_t t,void **p){(void)t;(void)p;return ESRCH;}
int pthread_detach(pthread_t t){(void)t;return ESRCH;}
int pthread_attr_init(pthread_attr_t *a){*a=PTHREAD_CREATE_JOINABLE;return 0;}
int pthread_attr_destroy(pthread_attr_t *a){(void)a;return 0;}
int pthread_attr_getdetachstate(const pthread_attr_t *a,int *v){*v=(int)*a;return 0;}
int pthread_attr_setdetachstate(pthread_attr_t *a,int v){
    if(v!=PTHREAD_CREATE_JOINABLE&&v!=PTHREAD_CREATE_DETACHED)return EINVAL;
    *a=(unsigned int)v;return 0;
}
int pthread_mutexattr_init(pthread_mutexattr_t *a){*a=0;return 0;}
int pthread_mutexattr_destroy(pthread_mutexattr_t *a){(void)a;return 0;}
int pthread_mutexattr_gettype(const pthread_mutexattr_t *a,int *v){*v=(int)*a;return 0;}
int pthread_mutexattr_settype(pthread_mutexattr_t *a,int v){
    if(v==PTHREAD_MUTEX_ERRORCHECK||v==PTHREAD_MUTEX_RECURSIVE)return ENOTSUP;
    if(v!=PTHREAD_MUTEX_NORMAL)return EINVAL;
    *a=0;return 0;
}
int pthread_mutexattr_getrobust(const pthread_mutexattr_t *a,int *v){(void)a;*v=PTHREAD_MUTEX_STALLED;return 0;}
int pthread_mutexattr_setrobust(pthread_mutexattr_t *a,int v){
    (void)a;return v==PTHREAD_MUTEX_STALLED?0:v==PTHREAD_MUTEX_ROBUST?ENOTSUP:EINVAL;
}
int pthread_mutex_init(pthread_mutex_t *m,const pthread_mutexattr_t *a){
    if(a&&*a)return ENOTSUP;
    __atomic_store_n(&m->state,0,__ATOMIC_RELAXED);return 0;
}
int pthread_mutex_destroy(pthread_mutex_t *m){
    return __atomic_load_n(&m->state,__ATOMIC_ACQUIRE)?EBUSY:0;
}
int pthread_mutex_trylock(pthread_mutex_t *m){
    int zero=0;
    return __atomic_compare_exchange_n(&m->state,&zero,1,0,__ATOMIC_ACQUIRE,__ATOMIC_RELAXED)?0:EBUSY;
}
int pthread_mutex_lock(pthread_mutex_t *m){
    if(!pthread_mutex_trylock(m))return 0;
    while(__atomic_exchange_n(&m->state,2,__ATOMIC_ACQUIRE)!=0){
        int e=futex(&m->state,0,2);
        if(e&&e!=EAGAIN&&e!=EINTR)return e;
    }
    return 0;
}
int pthread_mutex_unlock(pthread_mutex_t *m){
    int state=__atomic_exchange_n(&m->state,0,__ATOMIC_RELEASE);
    return state==2?futex(&m->state,1,1):state==1?0:EPERM;
}
int pthread_condattr_init(pthread_condattr_t *a){*a=0;return 0;}
int pthread_condattr_destroy(pthread_condattr_t *a){(void)a;return 0;}
int pthread_cond_init(pthread_cond_t *c,const pthread_condattr_t *a){
    if(a&&*a)return ENOTSUP;
    __atomic_store_n(&c->sequence,0,__ATOMIC_RELAXED);
    __atomic_store_n(&c->waiters,0,__ATOMIC_RELAXED);return 0;
}
int pthread_cond_destroy(pthread_cond_t *c){
    return __atomic_load_n(&c->waiters,__ATOMIC_ACQUIRE)?EBUSY:0;
}
int pthread_cond_wait(pthread_cond_t *c,pthread_mutex_t *m){
    unsigned int seq=__atomic_load_n(&c->sequence,__ATOMIC_SEQ_CST);
    __atomic_add_fetch(&c->waiters,1,__ATOMIC_SEQ_CST);
    int e=pthread_mutex_unlock(m);
    if(!e){
        e=futex(&c->sequence,0,seq);
        if(e==EAGAIN||e==EINTR)e=0; /* legal spurious wakeup */
        int locked=pthread_mutex_lock(m);
        if(locked)e=locked;
    }
    __atomic_sub_fetch(&c->waiters,1,__ATOMIC_SEQ_CST);
    return e;
}
static int cond_wake(pthread_cond_t *c,unsigned int n){
    __atomic_add_fetch(&c->sequence,1,__ATOMIC_SEQ_CST);
    if(!__atomic_load_n(&c->waiters,__ATOMIC_SEQ_CST))return 0;
    return futex(&c->sequence,1,n);
}
int pthread_cond_signal(pthread_cond_t *c){return cond_wake(c,1);}
int pthread_cond_broadcast(pthread_cond_t *c){return cond_wake(c,INT_MAX);}
int pthread_sigmask(int how,const sigset_t *set,sigset_t *old){
    int saved=errno;
    int result=sigprocmask(how,set,old);
    int e=result<0?errno:0;
    errno=saved;
    return e;
}
