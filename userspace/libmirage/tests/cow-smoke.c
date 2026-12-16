/* Native runtime regression: fork isolation, copyout, exit/exec and unmap. */
#include <assert.h>
#include <stdio.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <unistd.h>

static volatile unsigned char global_byte=19;
enum { REGION_SIZE=16*1024*1024, STEP=4096 };

static void wait_ok(pid_t child){
    int status=-1;
    assert(waitpid(child,&status,0)==child);
    assert(WIFEXITED(status)&&WEXITSTATUS(status)==0);
}

int main(void){
    volatile unsigned char *p=mmap(0,REGION_SIZE,PROT_READ|PROT_WRITE,
                                  MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    assert((void *)p!=MAP_FAILED);
    for(size_t i=0;i<REGION_SIZE;i+=STEP)p[i]=37;
    volatile unsigned char *q=mmap(0,STEP,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    assert((void *)q!=MAP_FAILED);
    q[0]=37;
    int fd[2];
    assert(pipe(fd)==0);
    pid_t child=fork();
    assert(child>=0);
    if(child==0){
        assert(close(fd[1])==0);
        assert(global_byte==19);
        /* Kernel copyout must privatize a shared writable region. */
        assert(read(fd[0],(void *)(p+STEP),1)==1);
        assert(p[STEP]==91);
        assert(p[0]==37&&q[0]==37);
        p[0]=54;
        global_byte=71;
        assert(close(fd[0])==0);
        assert(munmap((void *)p,REGION_SIZE)==0);
        assert(munmap((void *)q,STEP)==0);
        _exit(0);
    }
    assert(close(fd[0])==0);
    unsigned char marker=91;
    q[0]=43;
    global_byte=27;
    assert(write(fd[1],&marker,1)==1);
    assert(close(fd[1])==0);
    wait_ok(child);
    assert(global_byte==27&&q[0]==43&&p[0]==37&&p[STEP]==37);
    p[0]=43;
    assert(munmap((void *)q,STEP)==0);
    puts("COW parent/child and kernel copyout PASS");

    /* Fork/exec should not eagerly copy the retained large mapping. */
    for(int i=0;i<24;i++){
        child=fork();
        assert(child>=0);
        if(child==0){
            execl("/usr/bin/true","true",(char *)0);
            _exit(127);
        }
        wait_ok(child);
    }
    assert(p[0]==43&&p[STEP]==37);
    assert(munmap((void *)p,REGION_SIZE)==0);
    puts("COW fork/exec and munmap PASS");

    /* Repeatedly acquire and retire a larger anonymous allocation. */
    for(int i=0;i<4;i++){
        p=mmap(0,REGION_SIZE,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
        assert((void *)p!=MAP_FAILED);
        for(size_t j=0;j<REGION_SIZE;j+=STEP){assert(p[j]==0);p[j]=7;}
        assert(munmap((void *)p,REGION_SIZE)==0);
        (void)getpid();
    }
    puts("COW and physical-memory reuse smoke PASS");
    return 0;
}
