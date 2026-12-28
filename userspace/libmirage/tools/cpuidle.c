/* Mirage CPUIdle frontend; bounded polling and HLT policy, no arbitrary register access. */
#include <mirage/syscall.h>
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <fcntl.h>
#include <unistd.h>

static int status(void){
    int fd=open("/proc/cpuidle",O_RDONLY);
    if(fd<0){perror("/proc/cpuidle");return 1;}
    char buf[1024];
    ssize_t n;
    while((n=read(fd,buf,sizeof buf))>0){
        if(fwrite(buf,1,(size_t)n,stdout)!=(size_t)n){close(fd);return 1;}
    }
    if(n<0){perror("cpuidle status");close(fd);return 1;}
    close(fd);
    return 0;
}
int main(int argc,char **argv){
    if(argc==1 || (argc==2 && !strcmp(argv[1],"status")))return status();
    const char *const names[]={"auto","powersave","latency"};
    unsigned long op;
    for(op=0;op<3;op++)if(argc==2&&!strcmp(argv[1],names[op]))break;
    if(op==3){
        fputs("usage: cpuidle [status|auto|powersave|latency]\n",stderr);
        return 2;
    }
    unsigned long ret=mirage_syscall6(MIRAGE_SYS_CPUIDLE_POLICY,op,0,0,0,0,0);
    int error=mirage_error_to_errno(ret);
    if(error){errno=error;perror("cpuidle");return 1;}
    printf("Requested CPUIdle operation: %s (check per-CPU status)\n",names[op]);
    return status();
}
