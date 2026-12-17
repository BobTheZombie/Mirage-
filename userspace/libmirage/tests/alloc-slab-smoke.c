/* Stress thousands of live small allocations, realloc and fork inheritance. */
#include <assert.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <stdio.h>
#include <unistd.h>
#include <sys/wait.h>

enum { COUNT=8192 };
static unsigned char *items[COUNT];

int main(void){
    for(unsigned i=0;i<COUNT;i++){
        size_t n=16+(i%128);
        items[i]=malloc(n);
        assert(items[i] && ((uintptr_t)items[i]&15)==0);
        memset(items[i],(unsigned char)i,n);
    }
    for(unsigned i=0;i<COUNT;i++){
        size_t n=16+(i%128);
        for(size_t j=0;j<n;j++)assert(items[i][j]==(unsigned char)i);
        if(i%4==0){
            unsigned char *p=realloc(items[i],n+256);
            assert(p);
            for(size_t j=0;j<n;j++)assert(p[j]==(unsigned char)i);
            items[i]=p;
        }
    }
    void *aligned=0;
    assert(posix_memalign(&aligned,256,101)==0);
    assert(((uintptr_t)aligned&255)==0);
    free(aligned);
    unsigned char *zero=calloc(1,111);
    assert(zero);
    for(unsigned i=0;i<111;i++)assert(zero[i]==0);
    free(zero);

    pid_t child=fork();
    assert(child>=0);
    if(child==0){
        for(unsigned i=0;i<COUNT;i+=2){items[i][0]=33;free(items[i]);}
        _exit(0);
    }
    int status;
    assert(waitpid(child,&status,0)==child);
    assert(WIFEXITED(status)&&WEXITSTATUS(status)==0);
    for(unsigned i=0;i<COUNT;i++){
        assert(items[i][0]==(unsigned char)i);
        free(items[i]);
    }
    puts("libmirage 8192 live small allocations, realloc, alignment and fork PASS");
    return 0;
}
