/* Guest-only acceptance; opt-in native pthread lifecycle. */
#include <assert.h>
#include <errno.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <stdint.h>
#include <time.h>
#define WORKERS 6
#define ITERATIONS 2000
static pthread_mutex_t lock=PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t ready=PTHREAD_COND_INITIALIZER;
static pthread_once_t once=PTHREAD_ONCE_INIT;
static pthread_key_t key;
static unsigned arrived,go,once_count,destructed;
static unsigned long total;
static int *error_slots[WORKERS];
static _Thread_local int compiler_tls=123;
static _Thread_local _Alignas(64) unsigned compiler_zero;
static int *compiler_slots[WORKERS];
static void initialize(void){++once_count;}
static void destroy_value(void *p){free(p);__atomic_add_fetch(&destructed,1,__ATOMIC_RELAXED);}
static void *worker(void *arg){
    unsigned n=(unsigned)(uintptr_t)arg;
    assert(pthread_self()!=0);
    assert(compiler_tls==123 && compiler_zero==0 && ((uintptr_t)&compiler_zero%64)==0);
    compiler_tls=(int)n+1000;compiler_zero=n+1;compiler_slots[n]=&compiler_tls;
    assert(pthread_once(&once,initialize)==0);
    unsigned *value=malloc(sizeof *value);assert(value);*value=n;
    assert(pthread_setspecific(key,value)==0 && pthread_getspecific(key)==value);
    errno=(int)n+40;error_slots[n]=&errno;
    assert(pthread_mutex_lock(&lock)==0);
    ++arrived;assert(pthread_cond_broadcast(&ready)==0);
    while(!go)assert(pthread_cond_wait(&ready,&lock)==0);
    assert(pthread_mutex_unlock(&lock)==0);
    assert(errno==(int)n+40);
    assert(compiler_tls==(int)n+1000 && compiler_zero==n+1);
    for(unsigned i=0;i<ITERATIONS;i++){
        unsigned *p=malloc(sizeof *p);assert(p);*p=n+i;
        assert(pthread_mutex_lock(&lock)==0);++total;assert(pthread_mutex_unlock(&lock)==0);
        assert(*p==n+i);free(p);
    }
    assert(*(unsigned *)pthread_getspecific(key)==n);
    if(n&1)pthread_exit((void *)(uintptr_t)(n+100));
    return (void *)(uintptr_t)(n+100);
}
static void *short_worker(void *p){return p;}
static unsigned detached_done;
static void *detached_worker(void *p){
    (void)p;
    struct timespec delay={0,1000000};
    assert(nanosleep(&delay,NULL)==0);
    __atomic_store_n(&detached_done,1,__ATOMIC_RELEASE);
    return NULL;
}
int main(void){
    assert(compiler_tls==123 && compiler_zero==0 && ((uintptr_t)&compiler_zero%64)==0);
    compiler_tls=321;compiler_zero=99;
    assert(mirage_pthread_enable()==0);
    struct timespec deadline;
    if(clock_gettime(CLOCK_REALTIME,&deadline)==0){
        pthread_mutex_t timed_lock=PTHREAD_MUTEX_INITIALIZER;
        pthread_cond_t timed_cond=PTHREAD_COND_INITIALIZER;
        assert(pthread_mutex_lock(&timed_lock)==0);
        assert(pthread_cond_timedwait(&timed_cond,&timed_lock,&deadline)==ETIMEDOUT);
        assert(pthread_mutex_unlock(&timed_lock)==0);
        assert(pthread_cond_destroy(&timed_cond)==0);
        assert(pthread_mutex_destroy(&timed_lock)==0);
    }

    assert(pthread_key_create(&key,destroy_value)==0);
    pthread_t workers[WORKERS];errno=99;
    for(unsigned i=0;i<WORKERS;i++)assert(pthread_create(&workers[i],NULL,worker,(void *)(uintptr_t)i)==0);
    assert(pthread_mutex_lock(&lock)==0);
    while(arrived<WORKERS)assert(pthread_cond_wait(&ready,&lock)==0);
    for(unsigned i=0;i<WORKERS;i++){
        assert(error_slots[i]!=&errno && compiler_slots[i]!=&compiler_tls);
        for(unsigned j=0;j<i;j++)assert(error_slots[i]!=error_slots[j] && compiler_slots[i]!=compiler_slots[j]);
    }
    go=1;assert(pthread_cond_broadcast(&ready)==0);
    assert(pthread_mutex_unlock(&lock)==0);
    for(unsigned i=0;i<WORKERS;i++){
        void *result=NULL;assert(pthread_join(workers[i],&result)==0);
        assert((uintptr_t)result==i+100);
    }
    assert(errno==99 && once_count==1 && destructed==WORKERS && total==WORKERS*ITERATIONS);
    assert(compiler_tls==321 && compiler_zero==99);
    assert(pthread_key_delete(key)==0);
    assert(pthread_join(pthread_self(),NULL)==EDEADLK);
    pthread_attr_t attr;pthread_t detached;
    assert(pthread_attr_init(&attr)==0);
    assert(pthread_attr_setstacksize(&attr,64*1024)==0);
    assert(pthread_attr_setdetachstate(&attr,PTHREAD_CREATE_DETACHED)==0);
    assert(pthread_create(&detached,&attr,detached_worker,NULL)==0);
    assert(pthread_attr_destroy(&attr)==0);
    /* A detached worker may be gone by join time; neither case is joinable. */
    int e=pthread_join(detached,NULL);assert(e==EINVAL||e==ESRCH);
    while(!__atomic_load_n(&detached_done,__ATOMIC_ACQUIRE)){
        struct timespec delay={0,1000000};
        assert(nanosleep(&delay,NULL)==0);
    }
    puts("pthread-smoke: six workers, TLS, joins and detached worker passed; testing ID rollover");
    for(unsigned i=0;i<600;i++){
        pthread_t t;void *result=NULL;
        assert(pthread_create(&t,NULL,short_worker,(void *)(uintptr_t)i)==0);
        assert(pthread_join(t,&result)==0 && (uintptr_t)result==i);
        if((i+1)%100==0)printf("pthread-smoke: reclaimed %u workers\n",i+1);
    }
    puts("Mirage pthread lifecycle/TLS smoke passed");
    return 0;
}
