#define _GNU_SOURCE 1
#include <assert.h>
#include <ctype.h>
#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <limits.h>
#include <malloc.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <time.h>
#include <unistd.h>
#include <mirage/syscall.h>
_Static_assert(sizeof(struct stat)==120,"CStat size");
_Static_assert(offsetof(struct stat,st_mode)==16,"CStat mode");
_Static_assert(offsetof(struct stat,st_nlink)==24,"CStat links");
_Static_assert(offsetof(struct stat,st_atim)==72,"CStat timestamps");
_Static_assert(sizeof(struct dirent)==56,"CDirEntry size");
_Static_assert(offsetof(struct dirent,d_name)==19,"CDirEntry name");
_Static_assert(sizeof(struct timespec)==16,"MirageTimespec");
_Static_assert(MIRAGE_SYS_WRITE==19,"Mirage ABI, not Linux");
int main(int argc,char **argv) {
    char msg[64];
    assert(mirage_error_to_errno(MIRAGE_SYSCALL_ERROR_BIT|MIRAGE_ERR_FileNotFound)==ENOENT);
    assert(mirage_error_to_errno((unsigned long)-EINVAL)==EINVAL);
    assert(mirage_error_to_errno(0)==0);
    char *p=strdup("GNU/Mirage");
    assert(p && !strcmp(p,"GNU/Mirage"));
    p=realloc(p,64);assert(p);strcat(p," libc");
    assert(snprintf(msg,sizeof msg,"%s: %d",p,42)==19);
    assert(!strcmp(msg,"GNU/Mirage libc: 42"));
    free(p);
    void *aligned=0;assert(posix_memalign(&aligned,64,32)==0);assert(!((uintptr_t)aligned%64));free(aligned);
    errno=0;assert(close(-1)==-1 && errno!=0);
    int fd=open("/usr/bin/m1-terminal",O_RDONLY);
    if(fd<0){perror("open");return 1;}
    unsigned char magic[4];assert(read(fd,magic,4)==4);assert(!memcmp(magic,"\177ELF",4));assert(close(fd)==0);
    struct stat st;assert(stat("/usr/bin/m1-terminal",&st)==0 && S_ISREG(st.st_mode));
    DIR *dir=opendir("/usr/bin");assert(dir);assert(readdir(dir));assert(closedir(dir)==0);
    printf("GNU/Mirage C runtime: pid=%d argc=%d %s\n",(int)getpid(),argc,argc?argv[0]:"");
    return 0;
}

