/* Native guest acceptance. No weak fallback if hardware entropy fails. */
#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>
int main(void){
    unsigned char a[64],b[64],large[8192];
    struct stat st,alias;
    assert(stat("/dev/rng",&st)==0 && S_ISCHR(st.st_mode));
    assert(stat("/dev/urandom",&alias)==0 && st.st_ino==alias.st_ino);
    assert(stat("/dev/random",&alias)==0 && st.st_ino==alias.st_ino);
    assert((st.st_mode&0777)==0444);
    assert(open("/dev/rng",O_WRONLY)<0 && errno==EACCES);
    int fd=open("/dev/rng",O_RDONLY);
    assert(fd>=0 && fstat(fd,&alias)==0 && alias.st_ino==st.st_ino);
    assert(read(fd,NULL,0)==0);
    ssize_t n=read(fd,large,sizeof large);
    if(n<=0){perror("rng-smoke: hardware read");close(fd);return 1;}
    assert(n<=4096);
    assert(close(fd)==0);
    assert(getentropy(NULL,0)==0);
    assert(getentropy(large,257)<0 && errno==EIO);
    if(getentropy(a,sizeof a)<0 || getentropy(b,sizeof b)<0){
        perror("rng-smoke: getentropy");return 1;
    }
    assert(memcmp(a,b,sizeof a)!=0);
    puts("rng-smoke: PASS (native device, aliases, bounded read, getentropy)");
    return 0;
}
