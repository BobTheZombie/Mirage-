#define _GNU_SOURCE 1
#include <sys/socket.h>
#include <sys/un.h>
#include <sys/mman.h>
#include <sys/wait.h>
#include <stddef.h>
#include <stdint.h>
#include <unistd.h>
#include <fcntl.h>
#include <poll.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(x) do{if(!(x)){fprintf(stderr,"ipc-smoke: FAIL line %d: %s (errno=%d)\n",__LINE__,#x,errno);return 1;}}while(0)
static int anon_shared(void){
    volatile unsigned *shared=mmap(0,4096,PROT_READ|PROT_WRITE,MAP_SHARED|MAP_ANONYMOUS,-1,0);
    volatile unsigned *private=mmap(0,4096,PROT_READ|PROT_WRITE,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    CHECK((void *)shared!=MAP_FAILED&&(void *)private!=MAP_FAILED);
    CHECK(shared[0]==0&&private[0]==0);shared[0]=7;private[0]=9;
    pid_t child=fork();CHECK(child>=0);
    if(!child){
        if(shared[0]!=7||private[0]!=9)_exit(2);
        shared[0]=42;private[0]=99;
        if(munmap((void *)shared,4096)||munmap((void *)private,4096))_exit(3);
        _exit(0);
    }
    int status;CHECK(waitpid(child,&status,0)==child&&WIFEXITED(status)&&WEXITSTATUS(status)==0);
    CHECK(shared[0]==42&&private[0]==9);
    CHECK(!munmap((void *)shared,4096)&&!munmap((void *)private,4096));
    puts("ipc-smoke: shared physical backing across fork PASS");return 0;
}
static int pair_and_rights(void){
    int p[2];CHECK(!socketpair(AF_UNIX,SOCK_STREAM|SOCK_CLOEXEC|SOCK_NONBLOCK,0,p));
    CHECK((fcntl(p[0],F_GETFD)&FD_CLOEXEC)!=0);
    char ch=0;CHECK(read(p[1],&ch,1)<0&&errno==EAGAIN);
    CHECK(write(p[0],"X",1)==1);
    struct pollfd pollfd={p[1],POLLIN,0};CHECK(poll(&pollfd,1,0)==1&&(pollfd.revents&POLLIN));
    CHECK(read(p[1],&ch,1)==1&&ch=='X');
    char path[]="/tmp/mirage-ipc-XXXXXX";int file=mkstemp(path);CHECK(file>=0);
    CHECK(write(file,"Mirage",6)==6&&lseek(file,1,SEEK_SET)==1);
    CHECK(!unlink(path));
    union { struct cmsghdr align; unsigned char bytes[CMSG_SPACE(sizeof(int))]; } control={0};
    char data='R';struct iovec iov={&data,1};
    struct msghdr m={0};m.msg_iov=&iov;m.msg_iovlen=1;m.msg_control=control.bytes;m.msg_controllen=sizeof control.bytes;
    struct cmsghdr *c=CMSG_FIRSTHDR(&m);CHECK(c);
    c->cmsg_len=CMSG_LEN(sizeof(int));c->cmsg_level=SOL_SOCKET;c->cmsg_type=SCM_RIGHTS;
    memcpy(CMSG_DATA(c),&file,sizeof file);
    CHECK(sendmsg(p[0],&m,MSG_NOSIGNAL)==1);
    CHECK(!close(file));
    memset(&control,0,sizeof control);data=0;
    CHECK(recvmsg(p[1],&m,MSG_CMSG_CLOEXEC)==1&&data=='R'&&!(m.msg_flags&MSG_CTRUNC));
    c=CMSG_FIRSTHDR(&m);CHECK(c&&c->cmsg_type==SCM_RIGHTS&&c->cmsg_level==SOL_SOCKET);
    int received=-1;memcpy(&received,CMSG_DATA(c),sizeof received);
    CHECK(received>=0&&(fcntl(received,F_GETFD)&FD_CLOEXEC));
    char out[6]={0};CHECK(read(received,out,5)==5&&!memcmp(out,"irage",5));
    CHECK(!close(received));
    CHECK(!close(p[0]));CHECK(read(p[1],&ch,1)==0);CHECK(!close(p[1]));
    /* More than the endpoint capacity, sequentially, to catch reclamation leaks. */
    for(int i=0;i<64;++i){CHECK(!socketpair(AF_UNIX,SOCK_STREAM,0,p));CHECK(!close(p[0])&&!close(p[1]));}
    puts("ipc-smoke: stream, poll, SCM_RIGHTS retained open description, EOF and cleanup PASS");return 0;
}
static int named(void){
    struct sockaddr_un address={0};address.sun_family=AF_UNIX;
    int n=snprintf(address.sun_path+1,sizeof address.sun_path-1,"mirage-ipc-%ld",(long)getpid());
    CHECK(n>0&&(size_t)n<sizeof address.sun_path-1);
    socklen_t len=(socklen_t)(offsetof(struct sockaddr_un,sun_path)+1+(size_t)n);
    int server=socket(AF_UNIX,SOCK_STREAM|SOCK_NONBLOCK,0);
#ifdef IPC_HOST_CHECK
    if(server<0&&(errno==EPERM||errno==EACCES)){puts("ipc-smoke: SKIP named socket (host sandbox)");return 0;}
#endif
    CHECK(server>=0);
    CHECK(!bind(server,(struct sockaddr *)&address,len)&&!listen(server,2));
    CHECK(accept(server,0,0)<0&&errno==EAGAIN);
    int client=socket(AF_UNIX,SOCK_STREAM,0);CHECK(client>=0);
    CHECK(!connect(client,(struct sockaddr *)&address,len));
    struct pollfd p={server,POLLIN,0};CHECK(poll(&p,1,0)==1&&(p.revents&POLLIN));
    int accepted=accept(server,0,0);CHECK(accepted>=0);
    CHECK(!close(server));CHECK(write(client,"OK",2)==2);
    char out[2];CHECK(read(accepted,out,2)==2&&!memcmp(out,"OK",2));
    CHECK(!close(client)&&!close(accepted));
    puts("ipc-smoke: abstract bind/listen/connect/accept PASS");return 0;
}
int main(void){
    if(anon_shared()||pair_and_rights()||named())return 1;
#ifdef IPC_HOST_CHECK
    puts("ipc-smoke: host-permitted checks PASS (not Mirage runtime evidence)");
#else
    puts("ipc-smoke: PASS");
#endif
    return 0;
}
