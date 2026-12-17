#include <stdlib.h>
#include <string.h>
#include <ctype.h>
#include <limits.h>
#include <errno.h>
#include <unistd.h>
#include <stdio.h>
#include <sys/mman.h>
#include <inttypes.h>
#include <pthread.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <time.h>
#include <signal.h>
#include <sys/wait.h>
/* Bounded, process-private arena: never expose the kernel's backing pointers.
 * Serialize both arena and mapped-block metadata with a process-private mutex. */
#define HEAP_BYTES (128UL*1024)
#define BLOCKS 256
static _Alignas(4096) unsigned char arena[HEAP_BYTES];
static struct allocation { size_t offset, size; int used; } blocks[BLOCKS];
/* Small allocations use the existing arena. Large/exhausted allocations
 * are private anonymous mappings, linked by metadata in userspace. */
struct mapped_block { struct mapped_block *next; void *user; size_t length, size; };
static struct mapped_block *mapped;
/* Keep only a bounded number of small, already private mappings. The
 * ordinary arena and all active-block metadata retain their original paths.
 * A cached mapping is never simultaneously on the active list. */
#define MAP_CACHE_SLOTS 8
#define MAP_CACHE_MAX_BYTES (512UL*1024)
#define MAP_CACHE_MAX_BLOCK (128UL*1024)
static struct mapped_block *mapped_cache;
static size_t mapped_cache_count,mapped_cache_bytes;

static struct mapped_block *reuse_mapping(size_t n,size_t align){
    struct mapped_block **best=0;
    size_t best_capacity=SIZE_MAX;
    for(struct mapped_block **link=&mapped_cache;*link;link=&(*link)->next){
        struct mapped_block *b=*link;
        size_t capacity=b->length-((uintptr_t)b->user-(uintptr_t)b);
        if(((uintptr_t)b->user&(align-1))==0 && capacity>=n && capacity<best_capacity
            && capacity-n<=n){
            best=link;best_capacity=capacity;
        }
    }
    if(!best)return 0;
    struct mapped_block *b=*best;
    *best=b->next;--mapped_cache_count;mapped_cache_bytes-=b->length;
    b->size=n;b->next=mapped;mapped=b;
    return b;
}
static int retain_mapping(struct mapped_block *b){
    if(b->length>MAP_CACHE_MAX_BLOCK || mapped_cache_count>=MAP_CACHE_SLOTS ||
        b->length>MAP_CACHE_MAX_BYTES-mapped_cache_bytes)return 0;
    b->next=mapped_cache;mapped_cache=b;
    ++mapped_cache_count;mapped_cache_bytes+=b->length;
    return 1;
}
static void *allocate_mapped(size_t n,size_t align){
    if(n>SIZE_MAX-sizeof(struct mapped_block)-align){errno=ENOMEM;return 0;}
    struct mapped_block *cached=reuse_mapping(n,align);
    if(cached)return cached->user;
    size_t len=n+sizeof(struct mapped_block)+align;
    struct mapped_block *b=mmap(0,len,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    if(b==MAP_FAILED)return 0;
    uintptr_t address=((uintptr_t)(b+1)+align-1)&~(uintptr_t)(align-1);
    *b=(struct mapped_block){mapped,(void*)address,len,n};mapped=b;return b->user;
}
/* Aggregate small allocations into size-class slabs. 64 objects share one
 * anonymous mapping instead of each object consuming a page and VM record.
 * All slab state is process-private, copied with normal fork COW, and
 * protected by the same heap mutex as the legacy arena and large objects. */
#define SLAB_SLOTS 64
#define SLAB_MAX_CLASS 2048UL
struct small_slab {
    struct small_slab *next;
    size_t stride, length, offset;
    uint64_t used;
    uint16_t requested[SLAB_SLOTS];
};
static struct small_slab *small_slabs;

static void *allocate_slab(size_t n,size_t align){
    size_t stride=16;
    while(stride<n||stride<align)stride*=2;
    if(stride>SLAB_MAX_CLASS)return 0;
    struct small_slab *s=small_slabs;
    while(s && (s->stride!=stride||s->used==UINT64_MAX))s=s->next;
    if(!s){
        size_t offset=(sizeof(*s)+stride-1)&~(stride-1);
        size_t length=(offset+SLAB_SLOTS*stride+4095)&~(size_t)4095;
        s=mmap(0,length,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
        if(s==MAP_FAILED)return 0;
        s->stride=stride;s->length=length;s->offset=offset;s->used=0;
        s->next=small_slabs;small_slabs=s;
    }
    unsigned slot=(unsigned)__builtin_ctzll(~s->used);
    s->used|=UINT64_C(1)<<slot;
    s->requested[slot]=(uint16_t)n;
    return (unsigned char *)s+s->offset+slot*s->stride;
}

static struct small_slab **find_slab(void *p,unsigned *slot){
    uintptr_t address=(uintptr_t)p;
    for(struct small_slab **link=&small_slabs;*link;link=&(*link)->next){
        struct small_slab *s=*link;
        uintptr_t first=(uintptr_t)s+s->offset;
        if(address<first||address-first>=SLAB_SLOTS*s->stride)continue;
        size_t relative=address-first;
        if(relative%s->stride)return 0;
        unsigned i=(unsigned)(relative/s->stride);
        if(!(s->used&(UINT64_C(1)<<i)))return 0;
        *slot=i;
        return link;
    }
    return 0;
}
static void release_slab(struct small_slab **link,unsigned slot){
    struct small_slab *s=*link;
    s->used&=~(UINT64_C(1)<<slot);
    s->requested[slot]=0;
    if(s->used)return;
    /* Keep at most one empty slab per size class for reuse. */
    for(struct small_slab *other=small_slabs;other;other=other->next){
        if(other!=s&&other->stride==s->stride&&!other->used){
            struct small_slab *next=s->next;
            size_t length=s->length;
            *link=next;
            if(munmap(s,length)!=0){s->next=next;*link=s;}
            return;
        }
    }
}
static void *allocate_fallback(size_t n,size_t align){
    if(n<=SLAB_MAX_CLASS&&align<=SLAB_MAX_CLASS)return allocate_slab(n,align);
    return allocate_mapped(n,align);
}

static void *allocate_unlocked(size_t n,size_t align) {
    if(!n)n=1;
    if(!align || (align&(align-1)) || align>4096){errno=EINVAL;return 0;}
    int slot=-1;
    for(int i=0;i<BLOCKS;i++)if(!blocks[i].used){slot=i;break;}
    if(slot<0||n>HEAP_BYTES/2)return allocate_fallback(n,align);
    size_t at=0;
    while(at<=HEAP_BYTES-n){
        at=(at+align-1)&~(align-1);
        if(at>HEAP_BYTES-n)break;
        int collision=0;
        for(int i=0;i<BLOCKS;i++)if(blocks[i].used && at<blocks[i].offset+blocks[i].size && blocks[i].offset<at+n){
            at=blocks[i].offset+blocks[i].size;collision=1;break;
        }
        if(!collision){blocks[slot]=(struct allocation){at,n,1};return arena+at;}
    }
    return allocate_fallback(n,align);
}
static pthread_mutex_t heap_lock=PTHREAD_MUTEX_INITIALIZER;
static void lock_heap(void){if(pthread_mutex_lock(&heap_lock))abort();}
static void unlock_heap(void){if(pthread_mutex_unlock(&heap_lock))abort();}
static void *allocate(size_t n,size_t align){lock_heap();void *p=allocate_unlocked(n,align);unlock_heap();return p;}
void *malloc(size_t n){return allocate(n,16);}
static void free_unlocked(void *p){if(!p)return;for(int i=0;i<BLOCKS;i++)if(blocks[i].used&&p==arena+blocks[i].offset){blocks[i].used=0;return;}
    unsigned slot;struct small_slab **slab=find_slab(p,&slot);
    if(slab){release_slab(slab,slot);return;}
    struct mapped_block **link=&mapped;
    while(*link){struct mapped_block *b=*link;if(b->user==p){struct mapped_block *next=b->next;size_t len=b->length;
        *link=next;
        if(retain_mapping(b))return;
        if(munmap(b,len)!=0){b->next=next;*link=b;}return;}link=&b->next;}
}
void free(void *p){lock_heap();free_unlocked(p);unlock_heap();}
void *calloc(size_t n,size_t s){if(s&&n>SIZE_MAX/s){errno=ENOMEM;return 0;}void *p=malloc(n*s);if(p)memset(p,0,n*s);return p;}
static void *realloc_unlocked(void *p,size_t n){
    if(!p)return allocate_unlocked(n,16);
    if(!n){free_unlocked(p);return 0;}
    for(int i=0;i<BLOCKS;i++)if(blocks[i].used&&p==arena+blocks[i].offset){
        size_t old=blocks[i].size;
        if(n<=old){blocks[i].size=n;return p;}
        void *q=allocate_unlocked(n,16);
        if(q){memcpy(q,p,old);free_unlocked(p);}
        return q;
    }
    unsigned slot;
    struct small_slab **link=find_slab(p,&slot);
    if(link){
        struct small_slab *s=*link;
        size_t old=s->requested[slot];
        if(n<=s->stride){s->requested[slot]=(uint16_t)n;return p;}
        void *q=allocate_unlocked(n,16);
        if(q){memcpy(q,p,old);free_unlocked(p);}
        return q;
    }
    for(struct mapped_block *b=mapped;b;b=b->next)if(b->user==p){
        if(n<=b->size){b->size=n;return p;}
        void *q=allocate_unlocked(n,16);
        if(q){memcpy(q,p,b->size);free_unlocked(p);}
        return q;
    }
    errno=EINVAL;return 0;
}
void *realloc(void *p,size_t n){lock_heap();void *q=realloc_unlocked(p,n);unlock_heap();return q;}
void *reallocarray(void *p,size_t n,size_t s){if(s&&n>SIZE_MAX/s){errno=ENOMEM;return 0;}return realloc(p,n*s);}
void *memalign(size_t a,size_t n){return allocate(n,a);}
void *aligned_alloc(size_t a,size_t n){if(!a||n%a){errno=EINVAL;return 0;}return allocate(n,a);}
int posix_memalign(void **p,size_t a,size_t n){if(!p||a<sizeof(void*)||(a&(a-1)))return EINVAL;int saved=errno;void *q=allocate(n,a);int e=q?0:errno;errno=saved;if(q)*p=q;return e;}
/* C rand/srand: process-local atomic state, deterministic for a seed.
 * This is not a cryptographic random source. */
static unsigned int rand_state=1;
void srand(unsigned int seed){__atomic_store_n(&rand_state,seed,__ATOMIC_RELAXED);}
int rand(void){
    unsigned int old=__atomic_load_n(&rand_state,__ATOMIC_RELAXED),next;
    do { next=old*1664525U+1013904223U; }
    while(!__atomic_compare_exchange_n(&rand_state,&old,next,0,__ATOMIC_RELAXED,__ATOMIC_RELAXED));
    return (int)(next>>1);
}
/* Exclusive creation prevents following an attacker-created file or
 * replacing an existing path. Names are not cryptographically random:
 * Mirage does not yet export a kernel entropy source. */
static uint64_t temp_sequence;
static uint64_t temp_mix(uint64_t n){
    n=(n^(n>>30))*UINT64_C(0xbf58476d1ce4e5b9);
    n=(n^(n>>27))*UINT64_C(0x94d049bb133111eb);
    return n^(n>>31);
}
static int create_temp(char *pattern,int directory){
    static const char alphabet[]="abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    if(!pattern){errno=EINVAL;return -1;}
    size_t length=strlen(pattern);
    if(length<6||memcmp(pattern+length-6,"XXXXXX",6)!=0){errno=EINVAL;return -1;}
    char *suffix=pattern+length-6;
    struct timespec now={0,0};
    int saved=errno;
    (void)clock_gettime(CLOCK_MONOTONIC,&now);
    uint64_t base=(uint64_t)now.tv_sec ^ ((uint64_t)now.tv_nsec<<32) ^ ((uint64_t)(unsigned)getpid()<<16);
    for(unsigned attempt=0;attempt<256;attempt++){
        uint64_t n=temp_mix(base+__atomic_add_fetch(&temp_sequence,UINT64_C(0x9e3779b97f4a7c15),__ATOMIC_RELAXED));
        for(unsigned i=0;i<6;i++){suffix[i]=alphabet[n%62];n/=62;}
        int result=directory?mkdir(pattern,0700):open(pattern,O_RDWR|O_CREAT|O_EXCL,0600);
        if(result>=0){errno=saved;return result;}
        if(errno!=EEXIST)break;
    }
    memcpy(suffix,"XXXXXX",6);
    return -1;
}
int mkstemp(char *pattern){return create_temp(pattern,0);}
char *mkdtemp(char *pattern){return create_temp(pattern,1)==0?pattern:NULL;}

char **environ;
/* Borrow argv storage, which persists throughout normal process startup.
 * No /proc lookup or allocation is needed. setprogname likewise borrows
 * the supplied string; callers must keep that string alive. */
static char unknown_program[]="?";
char *program_invocation_name=unknown_program;
char *program_invocation_short_name=unknown_program;
void setprogname(const char *name){
    if(!name||!*name)name=unknown_program;
    const char *base=strrchr(name,'/');
    program_invocation_name=(char *)name;
    program_invocation_short_name=(char *)(base?base+1:name);
}
const char *getprogname(void){return program_invocation_short_name;}
void __mirage_init_progname(long argc,char **argv){
    setprogname(argc>0&&argv?argv[0]:0);
}
/* Permit a shell to supply its own environment backend while retaining
 * libc's other functions from this archive member. */
__attribute__((weak)) char *getenv(const char *name){if(!name||!*name||strchr(name,'='))return 0;size_t n=strlen(name);if(environ)for(char **p=environ;*p;p++)if(!strncmp(*p,name,n)&&(*p)[n]=='=')return *p+n+1;return 0;}
static unsigned long parse(const char *s,char **end,int base,int *neg,int *overflow,unsigned long limit_pos,unsigned long limit_neg){
    const char *original=s;while(isspace((unsigned char)*s))s++;
    *neg=(*s=='-');if(*s=='+'||*s=='-')s++;
    if(base && (base<2||base>36)){errno=EINVAL;if(end)*end=(char*)original;return 0;}
    if((base==0||base==16)&&s[0]=='0'&&(s[1]=='x'||s[1]=='X')&&isxdigit((unsigned char)s[2])){base=16;s+=2;}
    if(!base)base=*s=='0'?8:10;
    unsigned long limit=*neg?limit_neg:limit_pos,value=0;const char *start=s;
    for(;*s;s++){int c=tolower((unsigned char)*s),d=isdigit(c)?c-'0':c>='a'&&c<='z'?c-'a'+10:99;if(d>=base)break;
        if(value>(limit-(unsigned long)d)/(unsigned long)base){*overflow=1;value=limit;}else if(!*overflow)value=value*(unsigned long)base+(unsigned long)d;}
    if(end)*end=(char*)(s==start?original:s);
    if(*overflow)errno=ERANGE;
    return value;
}
unsigned long strtoul(const char *s,char **end,int base){int neg=0,ov=0;unsigned long u=parse(s,end,base,&neg,&ov,ULONG_MAX,ULONG_MAX);return neg&&!ov?0UL-u:u;}
long strtol(const char *s,char **end,int base){int neg=0,ov=0;unsigned long u=parse(s,end,base,&neg,&ov,LONG_MAX,(unsigned long)LONG_MAX+1);return neg?(u==(unsigned long)LONG_MAX+1?LONG_MIN:-(long)u):(long)u;}
_Static_assert(sizeof(long)==sizeof(long long), "Mirage LP64 integer conversion");
long long strtoll(const char *s,char **e,int b){return (long long)strtol(s,e,b);}
unsigned long long strtoull(const char *s,char **e,int b){return (unsigned long long)strtoul(s,e,b);}
intmax_t strtoimax(const char *s,char **e,int b){return (intmax_t)strtol(s,e,b);}
uintmax_t strtoumax(const char *s,char **e,int b){return (uintmax_t)strtoul(s,e,b);}
int atoi(const char *s){return (int)strtol(s,0,10);}
long atol(const char *s){return strtol(s,0,10);}
int abs(int n){return n<0?-n:n;}
long labs(long n){return n<0?-n:n;}
long long llabs(long long n){return n<0?-n:n;}
long long atoll(const char *s){return strtoll(s,0,10);}
div_t div(int n,int d){return (div_t){n/d,n%d};}
ldiv_t ldiv(long n,long d){return (ldiv_t){n/d,n%d};}
lldiv_t lldiv(long long n,long long d){return (lldiv_t){n/d,n%d};}
void *bsearch(const void *key,const void *base,size_t n,size_t width,
              int (*compare)(const void *,const void *)){
    if(!width||n>SIZE_MAX/width)return 0;
    const unsigned char *p=base;
    size_t lo=0,hi=n;
    while(lo<hi){
        size_t mid=lo+(hi-lo)/2;
        const unsigned char *item=p+mid*width;
        int order=compare(key,item);
        if(!order)return (void *)item;
        if(order<0)hi=mid;else lo=mid+1;
    }
    return 0;
}
void _Exit(int n){_exit(n);}

/* Single-threaded process creation is the existing native fork contract.
 * Preserve signal state in parent and child; return a real wait status. */
int system(const char *command){
    if(!command)return access("/bin/sh",X_OK)==0;
    struct sigaction ignore={SIG_IGN,0,0},old_int,old_quit;
    sigset_t mask,old_mask;
    sigemptyset(&ignore.sa_mask);
    sigemptyset(&mask);sigaddset(&mask,SIGCHLD);
    if(sigaction(SIGINT,&ignore,&old_int)<0)return -1;
    if(sigaction(SIGQUIT,&ignore,&old_quit)<0){
        int e=errno;sigaction(SIGINT,&old_int,0);errno=e;return -1;
    }
    if(sigprocmask(SIG_BLOCK,&mask,&old_mask)<0){
        int e=errno;sigaction(SIGQUIT,&old_quit,0);sigaction(SIGINT,&old_int,0);errno=e;return -1;
    }
    pid_t pid=fork();
    if(pid==0){
        sigaction(SIGINT,&old_int,0);sigaction(SIGQUIT,&old_quit,0);
        sigprocmask(SIG_SETMASK,&old_mask,0);
        execl("/bin/sh","sh","-c",command,(char *)0);_exit(127);
    }
    int status=-1;
    if(pid>0){pid_t waited;do{waited=waitpid(pid,&status,0);}while(waited<0&&errno==EINTR);
        if(waited<0)status=-1;}
    int e=errno;
    sigaction(SIGQUIT,&old_quit,0);sigaction(SIGINT,&old_int,0);
    sigprocmask(SIG_SETMASK,&old_mask,0);errno=e;
    return status;
}
/* One LIFO registry for C and Itanium C++ ABI callbacks. Never call a
 * destructor while holding the registry lock; it may register another. */
#define EXIT_HANDLERS 256
struct exit_handler {
    void (*c)(void);
    void (*cxx)(void *);
    void *arg,*dso;
};
static struct exit_handler exit_handlers[EXIT_HANDLERS];
static size_t exit_count;
static pthread_mutex_t exit_lock=PTHREAD_MUTEX_INITIALIZER;
static void exit_lock_acquire(void){if(pthread_mutex_lock(&exit_lock))abort();}
static void exit_lock_release(void){if(pthread_mutex_unlock(&exit_lock))abort();}
static int register_exit(struct exit_handler h){
    exit_lock_acquire();
    while(exit_count&&!exit_handlers[exit_count-1].c&&!exit_handlers[exit_count-1].cxx)--exit_count;
    if(exit_count==EXIT_HANDLERS){exit_lock_release();errno=ENOMEM;return -1;}
    exit_handlers[exit_count++]=h;
    exit_lock_release();return 0;
}
int atexit(void (*fn)(void)){
    if(!fn){errno=EINVAL;return -1;}
    return register_exit((struct exit_handler){fn,0,0,0});
}
int __cxa_atexit(void (*fn)(void *),void *arg,void *dso){
    if(!fn){errno=EINVAL;return -1;}
    return register_exit((struct exit_handler){0,fn,arg,dso});
}
static void finalize_exit(void *dso,int all){
    for(;;){
        struct exit_handler h={0,0,0,0};
        exit_lock_acquire();
        for(size_t i=exit_count;i!=0;){
            --i;struct exit_handler *entry=&exit_handlers[i];
            if((all&&(entry->c||entry->cxx))||
               (!all&&entry->cxx&&(!dso||entry->dso==dso))){
                h=*entry;*entry=(struct exit_handler){0,0,0,0};break;
            }
        }
        while(exit_count&&!exit_handlers[exit_count-1].c&&!exit_handlers[exit_count-1].cxx)--exit_count;
        exit_lock_release();
        if(h.c)h.c();else if(h.cxx)h.cxx(h.arg);else return;
    }
}
void __cxa_finalize(void *dso){finalize_exit(dso,0);}
void exit(int n){finalize_exit(0,1);(void)fflush(0);_exit(n);}
void abort(void){_exit(134);}
void __mirage_assert_fail(const char *e,const char *f,int line){fprintf(stderr,"%s:%d: assertion failed: %s\n",f,line,e);abort();}


/* Single-threaded environment mutation. Only strings allocated by this
 * implementation are freed; initial strings live on the ELF stack. */
static char *env_vector[65];
static unsigned char env_owned[64];
static int env_prepare(void){
    if(environ==env_vector)return 0;
    size_t n=0; if(environ){while(environ[n]){if(n==64){errno=ENOMEM;return -1;}env_vector[n]=environ[n];++n;}}
    env_vector[n]=0;environ=env_vector;return 0;
}
__attribute__((weak)) int setenv(const char *key,const char *value,int overwrite){
    if(!key||!*key||strchr(key,'=')||!value){errno=EINVAL;return -1;}
    if(env_prepare())return -1;
    size_t k=strlen(key),v=strlen(value),i=0;
    while(env_vector[i]&&(strncmp(env_vector[i],key,k)||env_vector[i][k]!='='))++i;
    if(env_vector[i]&&!overwrite)return 0;
    if(i==64||k>SIZE_MAX-v-2){errno=ENOMEM;return -1;}
    char *entry=malloc(k+v+2);if(!entry)return -1;
    memcpy(entry,key,k);entry[k]='=';memcpy(entry+k+1,value,v+1);
    if(env_owned[i])free(env_vector[i]);
    env_vector[i]=entry;env_owned[i]=1;return 0;
}
__attribute__((weak)) int unsetenv(const char *key){
    if(!key||!*key||strchr(key,'=')){errno=EINVAL;return -1;}
    if(env_prepare())return -1;
    size_t n=strlen(key),i=0;
    while(env_vector[i]){
        if(strncmp(env_vector[i],key,n)||env_vector[i][n]!='='){++i;continue;}
        if(env_owned[i])free(env_vector[i]);
        size_t j=i;while(env_vector[j+1]){env_vector[j]=env_vector[j+1];env_owned[j]=env_owned[j+1];++j;}
        env_vector[j]=0;env_owned[j]=0;
    }return 0;
}

/* POSIX putenv installs the caller's actual string. Unlike setenv it
 * must neither copy the string nor free it on replacement/removal.
 * A name without '=' uses the traditional GNU removal extension. */
__attribute__((weak)) int putenv(char *entry){
    if(!entry||!*entry||*entry=='='){errno=EINVAL;return -1;}
    char *equal=strchr(entry,'=');
    if(!equal)return unsetenv(entry);
    if(env_prepare())return -1;
    size_t k=(size_t)(equal-entry),i=0;
    while(env_vector[i]&&(strncmp(env_vector[i],entry,k)||env_vector[i][k]!='='))++i;
    if(i==64){errno=ENOMEM;return -1;}
    if(env_owned[i]&&env_vector[i]!=entry)free(env_vector[i]);
    env_vector[i]=entry;env_owned[i]=0;
    return 0;
}

/* In-place heapsort: no auxiliary memory or recursion. */
static void sort_swap(unsigned char *a,unsigned char *b,size_t n){while(n--){unsigned char t=*a;*a++=*b;*b++=t;}}
static void sort_sift(unsigned char *p,size_t root,size_t count,size_t width,int (*cmp)(const void *,const void *)){
    while(root<count/2){size_t child=root*2+1;if(child+1<count&&cmp(p+child*width,p+(child+1)*width)<0)++child;
        if(cmp(p+root*width,p+child*width)>=0)break;
        sort_swap(p+root*width,p+child*width,width);root=child;}
}
void qsort(void *base,size_t n,size_t width,int (*cmp)(const void *,const void *)){
    if(!width||n<2||n>SIZE_MAX/width)return;
    unsigned char *p=base;
    for(size_t i=n/2;i>0;--i)sort_sift(p,i-1,n,width,cmp);
    for(size_t i=n-1;i>0;--i){sort_swap(p,p+i*width,width);sort_sift(p,0,i,width,cmp);}
}

/* Resolve one component at a time: the current VFS lstat/readlink operate
 * on final symlinks without traversing intermediate symlinks. Never collapse
 * ".." before testing its preceding component or expanding a link. */
char *realpath(const char *path,char *resolved){
    if(!path){errno=EINVAL;return NULL;}
    if(!*path){errno=ENOENT;return NULL;}
    char pending[PATH_MAX],current[PATH_MAX],target[PATH_MAX];
    size_t n=strnlen(path,sizeof pending);
    if(n==sizeof pending){errno=ENAMETOOLONG;return NULL;}
    memcpy(pending,path,n+1);
    if(path[0]=='/'){current[0]='/';current[1]=0;}
    else if(!getcwd(current,sizeof current))return NULL;
    unsigned links=0;
    size_t at=0;
    for(;;){
        while(pending[at]=='/')++at;
        if(!pending[at])break;
        size_t start=at;
        while(pending[at]&&pending[at]!='/')++at;
        size_t len=at-start;
        int more=pending[at]=='/';
        struct stat st;
        if(len==1&&pending[start]=='.'){
            if(access(current,X_OK)<0)return NULL;
            continue;
        }
        if(len==2&&pending[start]=='.'&&pending[start+1]=='.'){
            if(access(current,X_OK)<0)return NULL;
            char *slash=strrchr(current,'/');
            if(slash==current)current[1]=0;else *slash=0;
            continue;
        }
        if(len>NAME_MAX){errno=ENAMETOOLONG;return NULL;}
        if(access(current,X_OK)<0)return NULL;
        size_t parent=strlen(current);
        size_t sep=parent!=1;
        if(parent+sep+len>=sizeof current){errno=ENAMETOOLONG;return NULL;}
        if(sep)current[parent]='/';
        memcpy(current+parent+sep,pending+start,len);
        current[parent+sep+len]=0;
        if(lstat(current,&st)<0)return NULL;
        if(S_ISLNK(st.st_mode)){
            if(++links>40){errno=ELOOP;return NULL;}
            ssize_t got=readlink(current,target,sizeof target);
            if(got<0)return NULL;
            if(!got){errno=ENOENT;return NULL;}
            if((size_t)got>=sizeof target){errno=ENAMETOOLONG;return NULL;}
            size_t tail=strlen(pending+at);
            if((size_t)got+tail>=sizeof pending){errno=ENAMETOOLONG;return NULL;}
            memmove(pending+got,pending+at,tail+1);
            memcpy(pending,target,(size_t)got);
            if(target[0]=='/')current[1]=0;else current[parent]=0;
            at=0;
            continue;
        }
        if(more&&!S_ISDIR(st.st_mode)){errno=ENOTDIR;return NULL;}
        if(more&&access(current,X_OK)<0)return NULL;
    }
    if(!resolved)return strdup(current);
    memcpy(resolved,current,strlen(current)+1);
    return resolved;
}
char *canonicalize_file_name(const char *path){return realpath(path,NULL);}
