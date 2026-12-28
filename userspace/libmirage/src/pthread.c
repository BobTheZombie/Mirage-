/* Native process-private futex synchronization. No host pthread dependency. */
#include <pthread.h>
#include <signal.h>
#include <errno.h>
#include <limits.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <sys/mman.h>
#include <mirage/tls.h>
#include <mirage/syscall.h>
_Static_assert(sizeof(int)==4,"futex word ABI");
_Static_assert(sizeof(sigset_t)==8,"signal mask ABI");

static int futex_timeout(void *word,unsigned long op,unsigned int value,const struct timespec *relative){
    unsigned long raw=mirage_syscall6(MIRAGE_SYS_FUTEX,(unsigned long)word,op|0x80,value,(unsigned long)relative,0,0);
    return mirage_error_to_errno(raw);
}

static int futex(void *word,unsigned long op,unsigned int value){return futex_timeout(word,op,value,NULL);}

/* The worker's mapped stack is reclaimed by a different thread only
 * after the kernel publishes completion and removes the MTSS record. */
#define WORKER_LIMIT 4095
#define WORKER_STACK (128UL*1024)
#define CLONE_THREAD_FLAGS 0x90f00UL
struct worker {
    pthread_t tid;
    void *stack, *arg, *result;
    size_t stacksize;
    void *(*entry)(void *);
    unsigned int done;
    int used, detached, joining;
};
static struct worker workers[WORKER_LIMIT];
static pthread_mutex_t registry=PTHREAD_MUTEX_INITIALIZER;
static struct mirage_tls main_tls={.self=&main_tls};
static unsigned int tls_active,workers_enabled;
/* Absolute linker symbols: their address is the size, not a load. */
extern const unsigned char __mirage_tls_start[],__mirage_tls_filesz[],__mirage_tls_span[];

struct mirage_tls *__mirage_tls_current(void){
    if(!__atomic_load_n(&tls_active,__ATOMIC_ACQUIRE))return &main_tls;
    struct mirage_tls *tls;
    __asm__ volatile("mov %%fs:0,%0":"=r"(tls));
    return tls;
}
/* These are absolute linker values, possibly zero. Do not let C's
 * non-null object-address assumptions optimize away the zero-size case. */
static size_t tls_span(void){
    size_t n;__asm__("mov $__mirage_tls_span,%0":"=r"(n));return n;
}
static size_t tls_filesz(void){
    size_t n;__asm__("mov $__mirage_tls_filesz,%0":"=r"(n));return n;
}
static struct mirage_tls *init_tls_image(void *base){
    size_t span=tls_span(),filesz=tls_filesz();
    memset(base,0,span+sizeof(struct mirage_tls));
    if(filesz)memcpy(base,__mirage_tls_start,filesz);
    struct mirage_tls *tp=(struct mirage_tls *)((unsigned char *)base+span);
    tp->self=tp;
    return tp;
}
static int activate_main_tls(void){
    if(__atomic_load_n(&tls_active,__ATOMIC_ACQUIRE))return 0;
    struct mirage_tls *tp=&main_tls;
    void *region=NULL;
    size_t length=tls_span()+sizeof(struct mirage_tls);
    if(tls_span()){
        region=mmap(NULL,length,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
        if(region==MAP_FAILED)return errno;
        tp=init_tls_image(region);
        *tp=main_tls;tp->self=tp;
    }
    unsigned long raw=mirage_syscall6(MIRAGE_SYS_SET_THREAD_AREA,(unsigned long)tp,0,0,0,0,0);
    int e=mirage_error_to_errno(raw);
    if(e){if(region)(void)munmap(region,length);return e;}
    __atomic_store_n(&tls_active,1,__ATOMIC_RELEASE);
    return 0;
}
void __mirage_tls_startup(void){
    /* Existing non-TLS programs retain the bootstrap path until opt-in.
     * Programs with compiler TLS must install FS before entering main. */
    if(tls_span()&&activate_main_tls())_exit(127);
}
int mirage_pthread_enable(void){
    int e=activate_main_tls();
    if(!e)__atomic_store_n(&workers_enabled,1,__ATOMIC_RELEASE);
    return e;
}
pthread_t pthread_self(void){
    unsigned long raw=mirage_syscall6(MIRAGE_SYS_GETTID,0,0,0,0,0,0);
    return mirage_error_to_errno(raw)?0:raw;
}
int pthread_equal(pthread_t a,pthread_t b){return a==b;}
int pthread_setaffinity_np(pthread_t t,size_t n,const cpu_set_t *set){if(!t)return ESRCH;return mirage_error_to_errno(mirage_syscall6(MIRAGE_SYS_SCHED_SETAFFINITY,t,n,(unsigned long)set,0,0,0));}
int pthread_getaffinity_np(pthread_t t,size_t n,cpu_set_t *set){if(!t)return ESRCH;return mirage_error_to_errno(mirage_syscall6(MIRAGE_SYS_SCHED_GETAFFINITY,t,n,(unsigned long)set,0,0,0));}
static struct worker *find_worker(pthread_t t){
    for(unsigned i=0;i<WORKER_LIMIT;i++)if(workers[i].used&&workers[i].tid==t)return &workers[i];
    return NULL;
}
static int reclaim_worker(struct worker *w){
    if(munmap(w->stack,w->stacksize)<0)return errno;
    memset(w,0,sizeof *w);return 0;
}
static void reap_detached(void){
    for(unsigned i=0;i<WORKER_LIMIT;i++){
        struct worker *w=&workers[i];
        if(w->used&&w->detached&&__atomic_load_n(&w->done,__ATOMIC_ACQUIRE))
            (void)reclaim_worker(w);
    }
}
static int registry_lock(void){return pthread_mutex_lock(&registry);}
static void registry_unlock(void){if(pthread_mutex_unlock(&registry))abort();}

extern void __mirage_pthread_start(void);
__asm__(".text\n"
        ".global __mirage_pthread_start\n"
        ".type __mirage_pthread_start,@function\n"
        "__mirage_pthread_start:\n"
        "xor %ebp,%ebp\n"
        "cld\n"
        "and $-16,%rsp\n"
        "call __mirage_pthread_run\n"
        "ud2\n"
        ".size __mirage_pthread_start,.-__mirage_pthread_start\n");
void __mirage_pthread_run(void) __attribute__((noreturn));
void __mirage_pthread_run(void){
    struct worker *w=__mirage_tls_current()->worker;
    /* The creator publishes the ID before the worker runs its callback. */
    if(registry_lock())abort();
    registry_unlock();
    pthread_exit(w->entry(w->arg));
}
int pthread_create(pthread_t *t,const pthread_attr_t *a,void *(*fn)(void *),void *p){
    int saved=errno,e=0;
    if(!t||!fn||(a&&(a->detachstate>PTHREAD_CREATE_DETACHED||a->stacksize<PTHREAD_STACK_MIN||a->stacksize>1024UL*1024)))return EINVAL;
    if(!__atomic_load_n(&workers_enabled,__ATOMIC_ACQUIRE)){
        const char *opt=getenv("MIRAGE_EXPERIMENTAL_PTHREAD");
        if(!opt||strcmp(opt,"1"))return EAGAIN;
        e=mirage_pthread_enable();if(e)return e;
    }
    e=registry_lock();if(e)return e;
    reap_detached();
    struct worker *w=NULL;
    for(unsigned i=0;i<WORKER_LIMIT;i++)if(!workers[i].used){w=&workers[i];break;}
    if(!w){e=EAGAIN;goto out;}
    size_t stacksize=a?a->stacksize:WORKER_STACK;
    stacksize=(stacksize+4095)&~4095UL;
    size_t mapped=stacksize+tls_span()+sizeof(struct mirage_tls);
    void *stack=mmap(NULL,mapped,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    if(stack==MAP_FAILED){e=EAGAIN;goto out;}
    *w=(struct worker){.stack=stack,.stacksize=mapped,.arg=p,.entry=fn,.used=1,.detached=a&&a->detachstate==PTHREAD_CREATE_DETACHED};
    struct mirage_tls *tp=init_tls_image((unsigned char *)stack+stacksize);
    tp->self=tp;tp->worker=w;
    unsigned long raw=mirage_syscall6(MIRAGE_SYS_CLONE,(unsigned long)__mirage_pthread_start,
        2,CLONE_THREAD_FLAGS,(unsigned long)tp,(unsigned long)stack+stacksize,0);
    e=mirage_error_to_errno(raw);
    if(e){
        /* A failed clone has no live stack; make failed unmap retryable. */
        w->detached=1;__atomic_store_n(&w->done,1,__ATOMIC_RELEASE);
        (void)reclaim_worker(w);e=(e==ENOMEM)?EAGAIN:e;goto out;
    }
    w->tid=raw;*t=raw;
out:
    registry_unlock();errno=saved;return e;
}
int pthread_join(pthread_t t,void **p){
    if(t==pthread_self())return EDEADLK;
    int saved=errno,e=registry_lock();if(e)return e;
    reap_detached();
    struct worker *w=find_worker(t);
    if(!w){registry_unlock();errno=saved;return ESRCH;}
    if(w->detached||w->joining){registry_unlock();errno=saved;return EINVAL;}
    w->joining=1;
    registry_unlock();
    while(!__atomic_load_n(&w->done,__ATOMIC_ACQUIRE)){
        e=futex(&w->done,0,0);
        if(e&&e!=EAGAIN&&e!=EINTR){
            if(registry_lock())abort();
            w->joining=0;registry_unlock();errno=saved;return e;
        }
    }
    if(registry_lock())abort();
    void *result=w->result;
    e=reclaim_worker(w);
    if(e)w->joining=0;
    else if(p)*p=result;
    registry_unlock();errno=saved;return e;
}
int pthread_detach(pthread_t t){
    int saved=errno,e=registry_lock();if(e)return e;
    struct worker *w=find_worker(t);
    if(!w)e=ESRCH;
    else if(w->detached||w->joining)e=EINVAL;
    else {w->detached=1;reap_detached();}
    registry_unlock();errno=saved;return e;
}
static struct key_record {unsigned long generation;int used;void (*destroy)(void *);} keys[PTHREAD_KEYS_MAX];
static unsigned long key_generation=1;
static int key_valid(pthread_key_t key){
    unsigned i=(unsigned)(key%PTHREAD_KEYS_MAX);
    return keys[i].used&&keys[i].generation==key/PTHREAD_KEYS_MAX;
}
int pthread_key_create(pthread_key_t *key,void (*destroy)(void *)){
    if(!key)return EINVAL;
    int e=registry_lock();if(e)return e;
    e=EAGAIN;
    for(unsigned i=0;i<PTHREAD_KEYS_MAX;i++)if(!keys[i].used){
        if(key_generation>=ULONG_MAX/PTHREAD_KEYS_MAX)break;
        keys[i]=(struct key_record){key_generation++,1,destroy};
        *key=keys[i].generation*PTHREAD_KEYS_MAX+i;e=0;break;
    }
    registry_unlock();return e;
}
int pthread_key_delete(pthread_key_t key){
    int e=registry_lock();if(e)return e;
    if(!key_valid(key))e=EINVAL;
    else keys[key%PTHREAD_KEYS_MAX].used=0;
    registry_unlock();return e;
}
void *pthread_getspecific(pthread_key_t key){
    if(registry_lock())return NULL;
    struct mirage_tls *tls=__mirage_tls_current();
    unsigned i=(unsigned)(key%PTHREAD_KEYS_MAX);
    void *value=key_valid(key)&&tls->keys[i].key==key?tls->keys[i].value:NULL;
    registry_unlock();return value;
}
int pthread_setspecific(pthread_key_t key,const void *value){
    int e=registry_lock();if(e)return e;
    if(!key_valid(key))e=EINVAL;
    else {
        struct mirage_tls *tls=__mirage_tls_current();
        unsigned i=(unsigned)(key%PTHREAD_KEYS_MAX);
        tls->keys[i].key=key;tls->keys[i].value=(void *)value;
    }
    registry_unlock();return e;
}
static void run_destructors(struct mirage_tls *tls){
    for(unsigned pass=0;pass<PTHREAD_DESTRUCTOR_ITERATIONS;pass++){
        int ran=0;
        for(unsigned i=0;i<PTHREAD_KEYS_MAX;i++){
            if(registry_lock())abort();
            void *value=tls->keys[i].value;
            void (*destroy)(void *)=NULL;
            if(value&&key_valid(tls->keys[i].key))destroy=keys[i].destroy;
            tls->keys[i].value=NULL;
            registry_unlock();
            if(destroy){ran=1;destroy(value);}
        }
        if(!ran)break;
    }
}
void pthread_exit(void *result){
    struct mirage_tls *tls=__mirage_tls_current();
    run_destructors(tls);
    struct worker *w=tls->worker;
    if(w)w->result=result;
    (void)mirage_syscall6(MIRAGE_SYS_THREAD_EXIT,0,w?(unsigned long)&w->done:0,0,0,0,0);
    _exit(127); /* unreachable after successful thread exit */
}
int pthread_once(pthread_once_t *once,void (*init)(void)){
    unsigned int expected=0;
    if(__atomic_compare_exchange_n(&once->state,&expected,1,0,__ATOMIC_ACQ_REL,__ATOMIC_ACQUIRE)){
        init();
        __atomic_store_n(&once->state,2,__ATOMIC_RELEASE);
        return futex(&once->state,1,INT_MAX);
    }
    while(__atomic_load_n(&once->state,__ATOMIC_ACQUIRE)!=2){
        int e=futex(&once->state,0,1);
        if(e&&e!=EAGAIN&&e!=EINTR)return e;
    }
    return 0;
}
/* Reject fork while any experimental worker remains registered.
 * A proper multithreaded fork/atfork implementation is still required. */
int __mirage_pthread_fork_prepare(void){
    if(!__atomic_load_n(&workers_enabled,__ATOMIC_ACQUIRE))return 0;
    int e=registry_lock();if(e)return e;
    reap_detached();
    for(unsigned i=0;i<WORKER_LIMIT;i++)if(workers[i].used){
        registry_unlock();return ENOTSUP;
    }
    registry_unlock();return 0;
}
int pthread_attr_init(pthread_attr_t *a){*a=(pthread_attr_t){PTHREAD_CREATE_JOINABLE,WORKER_STACK};return 0;}
int pthread_attr_destroy(pthread_attr_t *a){(void)a;return 0;}
int pthread_attr_getdetachstate(const pthread_attr_t *a,int *v){*v=(int)a->detachstate;return 0;}
int pthread_attr_setdetachstate(pthread_attr_t *a,int v){
    if(v!=PTHREAD_CREATE_JOINABLE&&v!=PTHREAD_CREATE_DETACHED)return EINVAL;
    a->detachstate=(unsigned int)v;return 0;
}
int pthread_attr_getstacksize(const pthread_attr_t *a,size_t *size){*size=a->stacksize;return 0;}
int pthread_attr_setstacksize(pthread_attr_t *a,size_t size){
    if(size<PTHREAD_STACK_MIN||size>1024UL*1024)return EINVAL;
    a->stacksize=size;return 0;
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
static int cond_wait(pthread_cond_t *c,pthread_mutex_t *m,const struct timespec *absolute){
    unsigned int seq=__atomic_load_n(&c->sequence,__ATOMIC_SEQ_CST);
    __atomic_add_fetch(&c->waiters,1,__ATOMIC_SEQ_CST);
    int e=pthread_mutex_unlock(m);
    if(!e){
        struct timespec relative={0,0};
        if(absolute){
            struct timespec now;
            if(clock_gettime(CLOCK_REALTIME,&now)<0)e=errno;
            else if(absolute->tv_sec>now.tv_sec ||
                (absolute->tv_sec==now.tv_sec&&absolute->tv_nsec>now.tv_nsec)){
                // Use wide subtraction so even a distant deadline cannot
                // overflow signed time_t. Futex uses a relative interval.
                __int128 sec=(__int128)absolute->tv_sec-now.tv_sec;
                long nsec=absolute->tv_nsec-now.tv_nsec;
                if(nsec<0){--sec;nsec+=1000000000L;}
                relative.tv_sec=sec>LONG_MAX?LONG_MAX:(long)sec;
                relative.tv_nsec=nsec;
            }
        }
        if(!e)e=futex_timeout(&c->sequence,0,seq,absolute?&relative:NULL);
        if(e==EAGAIN||e==EINTR)e=0; /* legal spurious wakeup */
        int locked=pthread_mutex_lock(m);
        if(locked)e=locked;
    }
    __atomic_sub_fetch(&c->waiters,1,__ATOMIC_SEQ_CST);
    return e;
}
int pthread_cond_wait(pthread_cond_t *c,pthread_mutex_t *m){return cond_wait(c,m,NULL);}
int pthread_cond_timedwait(pthread_cond_t *c,pthread_mutex_t *m,const struct timespec *absolute){
    if(!absolute||absolute->tv_nsec<0||absolute->tv_nsec>=1000000000L)return EINVAL;
    return cond_wait(c,m,absolute);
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
