/* Root-requested AMD performance policy, never raw MSR access. */
#include <mirage/syscall.h>
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <fcntl.h>
#include <unistd.h>

static int status(void){
    int fd=open("/proc/amd_pstate",O_RDONLY);
    if(fd<0){perror("/proc/amd_pstate");return 1;}
    char buf[1024];
    ssize_t n;
    while((n=read(fd,buf,sizeof buf))>0){
        if(fwrite(buf,1,(size_t)n,stdout)!=(size_t)n){close(fd);return 1;}
    }
    if(n<0){perror("amd-pstate status");close(fd);return 1;}
    close(fd);
    return 0;
}
int main(int argc,char **argv){
    if(argc==1 || (argc==2 && !strcmp(argv[1],"status")))return status();
    const char *const names[]={"firmware","balanced","performance","powersave"};
    unsigned long policy;
    for(policy=0;policy<4;policy++)if(argc==2&&!strcmp(argv[1],names[policy]))break;
    if(policy==4){
        fputs("usage: amd-pstate [status|firmware|balanced|performance|powersave]\n",stderr);
        return 2;
    }
    unsigned long ret=mirage_syscall6(MIRAGE_SYS_AMD_PSTATE_POLICY,policy,0,0,0,0,0);
    int error=mirage_error_to_errno(ret);
    if(error){errno=error;perror("amd-pstate");return 1;}
    printf("Requested AMD policy: %s (check per-CPU status)\n",names[policy]);
    return status();
}
