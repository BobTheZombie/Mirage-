/* Guest acceptance: create all workers before releasing a common barrier.
 * Executor overlap is measured by kernel MTSS telemetry, not this program. */
#include <assert.h>
#include <errno.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define LIMIT 4095
#define ITERATIONS 500000U
static pthread_t threads[LIMIT];
static uint64_t results[LIMIT];
static uintptr_t tls_addresses[LIMIT];
static _Thread_local unsigned identity;
static pthread_mutex_t lock=PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t arrival=PTHREAD_COND_INITIALIZER;
static pthread_cond_t start=PTHREAD_COND_INITIALIZER;
static unsigned arrived,go;
static uint64_t checksum(unsigned id){
    uint64_t x=(uint64_t)id+1;
    for(unsigned i=0;i<ITERATIONS;i++)
        x=(x^(x>>13))*UINT64_C(6364136223846793005)+i+1;
    return x;
}
static void *worker(void *arg){
    unsigned id=(unsigned)(uintptr_t)arg;
    identity=id+1;
    tls_addresses[id]=(uintptr_t)&identity;
    assert(pthread_mutex_lock(&lock)==0);
    arrived++;
    assert(pthread_cond_signal(&arrival)==0);
    while(!go)assert(pthread_cond_wait(&start,&lock)==0);
    assert(pthread_mutex_unlock(&lock)==0);
    results[id]=checksum(id);
    assert(identity==id+1);
    return (void *)(uintptr_t)(id+1);
}
int main(int argc,char **argv){
    unsigned count=argc>1?(unsigned)atoi(argv[1]):196;
    if(!count||count>LIMIT){fputs("usage: smp-scale-smoke [1..4095]\n",stderr);return 2;}
    assert(mirage_pthread_enable()==0);
    cpu_set_t online,pin,actual;
    assert(sched_getaffinity(0,sizeof online,&online)==0);
    int cpu=sched_getcpu();assert(CPU_ISSET(cpu,&online));
    CPU_ZERO(&pin);CPU_SET(cpu,&pin);
    assert(sched_setaffinity(0,sizeof pin,&pin)==0);
    assert(sched_getcpu()==cpu);
    assert(pthread_getaffinity_np(pthread_self(),sizeof actual,&actual)==0);
    assert(CPU_COUNT(&actual)==1&&CPU_ISSET(cpu,&actual));
    assert(sched_setaffinity(0,sizeof online,&online)==0);
    unsigned created=0;
    int error=0;
    for(;created<count;created++){
        error=pthread_create(&threads[created],NULL,worker,(void *)(uintptr_t)created);
        if(error)break;
    }
    printf("smp-scale: created %u/%u workers\n",created,count);
    assert(fflush(stdout)==0);
    assert(pthread_mutex_lock(&lock)==0);
    while(arrived<created)assert(pthread_cond_wait(&arrival,&lock)==0);
    go=1;assert(pthread_cond_broadcast(&start)==0);
    assert(pthread_mutex_unlock(&lock)==0);
    for(unsigned i=0;i<created;i++){
        void *ret=NULL;assert(pthread_join(threads[i],&ret)==0);
        assert((uintptr_t)ret==i+1);
        assert(results[i]==checksum(i));
        assert(tls_addresses[i]!=(uintptr_t)&identity);
        for(unsigned j=0;j<i;j++)assert(tls_addresses[i]!=tls_addresses[j]);
    }
    if(error){fprintf(stderr,"smp-scale: worker creation failed at %u: %s\n",created,strerror(error));return 1;}
    printf("MTSS scale smoke passed: %u workers, independent TLS and verified checksums\n",created);
    return 0;
}
