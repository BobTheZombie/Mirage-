/* Mirage CPUFreq frontend; no raw MSR or arbitrary frequency writes. */
#include <mirage/syscall.h>
#include <errno.h>
#include <stdio.h>
#include <string.h>
#include <fcntl.h>
#include <unistd.h>

static int status(void){
    int fd=open("/proc/cpufreq",O_RDONLY);
    if(fd<0){perror("/proc/cpufreq");return 1;}
    char buf[1024];
    ssize_t n;
    while((n=read(fd,buf,sizeof buf))>0){
        if(fwrite(buf,1,(size_t)n,stdout)!=(size_t)n){close(fd);return 1;}
    }
    if(n<0){perror("cpufreq status");close(fd);return 1;}
    close(fd);
    return 0;
}
int main(int argc,char **argv){
    if(argc==1 || (argc==2 && !strcmp(argv[1],"status")))return status();
    const char *const names[]={"firmware","balanced","performance","powersave","dynamic","enable-cppc"};
    unsigned long op;
    for(op=0;op<6;op++)if(argc==2&&!strcmp(argv[1],names[op]))break;
    if(op==6){
        fputs("usage: cpufreq [status|firmware|balanced|performance|powersave|dynamic|enable-cppc]\n",stderr);
        return 2;
    }
    unsigned long ret=mirage_syscall6(MIRAGE_SYS_CPUFREQ_CONTROL,op,0,0,0,0,0);
    int error=mirage_error_to_errno(ret);
    if(error){errno=error;perror("cpufreq");return 1;}
    printf("Requested CPUFreq operation: %s (check per-CPU status)\n",names[op]);
    return status();
}
