#include <assert.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
#include <unistd.h>
#define CHUNKS 24
static pthread_t workers[CHUNKS];
static uint64_t results[CHUNKS];
static pthread_mutex_t lock=PTHREAD_MUTEX_INITIALIZER;
static pthread_cond_t ready=PTHREAD_COND_INITIALIZER;
static pthread_cond_t start=PTHREAD_COND_INITIALIZER;
static unsigned count,arrived,go,iterations;
static uint64_t nanos(void){
    struct timespec t;
    assert(clock_gettime(CLOCK_MONOTONIC,&t)==0);
    return (uint64_t)t.tv_sec*UINT64_C(1000000000)+(uint64_t)t.tv_nsec;
}
static uint64_t chunk(unsigned id){
    uint64_t x=(uint64_t)id+1;
    for(unsigned i=0;i<iterations;i++)
        x=(x^(x>>13))*UINT64_C(6364136223846793005)+i+1;
    return x;
}
static void *worker(void *arg){
    unsigned id=(unsigned)(uintptr_t)arg;
    assert(pthread_mutex_lock(&lock)==0);
    arrived++;
    assert(pthread_cond_signal(&ready)==0);
    while(!go)assert(pthread_cond_wait(&start,&lock)==0);
    assert(pthread_mutex_unlock(&lock)==0);
    for(unsigned i=id;i<CHUNKS;i+=count)results[i]=chunk(i);
    return 0;
}
static uint64_t run(unsigned n,uint64_t *check){
    count=n;arrived=0;go=0;
    for(unsigned i=0;i<CHUNKS;i++)results[i]=0;
    uint64_t begin=nanos();
    for(unsigned i=0;i<n;i++)assert(pthread_create(&workers[i],0,worker,(void *)(uintptr_t)i)==0);
    assert(pthread_mutex_lock(&lock)==0);
    while(arrived<n)assert(pthread_cond_wait(&ready,&lock)==0);
    uint64_t t0=nanos();
    go=1;assert(pthread_cond_broadcast(&start)==0);
    assert(pthread_mutex_unlock(&lock)==0);
    for(unsigned i=0;i<n;i++)assert(pthread_join(workers[i],0)==0);
    uint64_t elapsed=nanos()-t0;
    uint64_t sum=0;
    for(unsigned i=0;i<CHUNKS;i++)sum^=results[i]+UINT64_C(0x9e3779b97f4a7c15)*(i+1);
    *check=sum;
    printf("workers=%u iterations=%llu setup_ns=%llu run_ns=%llu checksum=%016llx\n",
        n,(unsigned long long)CHUNKS*iterations,(unsigned long long)(t0-begin),
        (unsigned long long)elapsed,(unsigned long long)sum);
    return elapsed;
}
int main(int argc,char **argv){
    iterations=argc>1?(unsigned)atoi(argv[1]):20000000U;
    if(!iterations||iterations>100000000U){fputs("usage: mtss-bench [iterations-per-chunk 1..100000000]\n",stderr);return 2;}
    assert(mirage_pthread_enable()==0);
    const unsigned counts[]={1,2,3,4,6,12,24};
    uint64_t expected=0;
    puts("MTSS fixed-work benchmark: identical 24 chunks, thread setup excluded from run_ns");
    for(unsigned repeat=0;repeat<3;repeat++){
        for(unsigned i=0;i<sizeof counts/sizeof counts[0];i++){
            uint64_t sum;run(counts[i],&sum);
            if(repeat==0&&i==0)expected=sum;
            else assert(sum==expected);
        }
    }
    volatile unsigned long total=0;
    uint64_t t0=nanos();
    for(unsigned i=0;i<100000;i++)total+=(unsigned long)getpid();
    uint64_t elapsed=nanos()-t0;
    printf("getpid_calls=100000 elapsed_ns=%llu checksum=%lu\n",(unsigned long long)elapsed,total);
    puts("MTSS fixed-work benchmark PASS");
    return 0;
}
