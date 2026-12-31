#define _GNU_SOURCE 1
#include "peer.h"
#include <unistd.h>
#include <fcntl.h>
#include <signal.h>
#include <sys/wait.h>
#include <errno.h>
#include <string.h>
static void close_fd(int *fd){if(*fd>=0){close(*fd);*fd=-1;}}
static int nonblock(int fd){int f=fcntl(fd,F_GETFL);return f<0?-1:fcntl(fd,F_SETFL,f|O_NONBLOCK);}
int peer_open(WlPeer *p,const char *program){
    memset(p,0,sizeof *p);p->rx=p->tx=-1;wl_init(&p->core);
    int a[2],b[2];if(pipe2(a,O_CLOEXEC)<0)return -1;
    if(pipe2(b,O_CLOEXEC)<0){close(a[0]);close(a[1]);return -1;}
    if(nonblock(a[1])||nonblock(b[0])){close(a[0]);close(a[1]);close(b[0]);close(b[1]);return -1;}
    pid_t pid=fork();
    if(pid==0){
        signal(SIGPIPE,SIG_DFL);
        close(a[1]);close(b[0]);
        if(dup2(a[0],0)<0||dup2(b[1],1)<0)_exit(126);
        if(a[0]>2)close(a[0]);
        if(b[1]>2)close(b[1]);
        int null=open("/dev/null",O_WRONLY);
        if(null<0||dup2(null,2)<0)_exit(126);
        if(null>2)close(null);
        char *args[]={(char *)program,0};execv(program,args);_exit(127);
    }
    close(a[0]);close(b[1]);
    if(pid<0){close(a[1]);close(b[0]);return -1;}
    p->pid=pid;p->rx=b[0];p->tx=a[1];return 0;
}
void peer_cancel(WlPeer *p){
    p->closing=1;close_fd(&p->rx);close_fd(&p->tx);
    if(p->pid>0)(void)kill(p->pid,SIGKILL);
}
static void broken(WlPeer *p){p->failed=1;close_fd(&p->rx);close_fd(&p->tx);if(p->pid>0)(void)kill(p->pid,SIGKILL);}
int peer_tick(WlPeer *p){
    int changed=0;
    if(p->rx>=0)for(int i=0;i<4;++i){
        uint8_t buf[4096];ssize_t n=read(p->rx,buf,sizeof buf);
        if(n>0){if(wl_feed(&p->core,buf,(size_t)n)){broken(p);changed=1;break;}continue;}
        if(n==0){close_fd(&p->rx);break;}
        if(errno==EINTR)continue;
        if(errno!=EAGAIN&&errno!=EWOULDBLOCK){broken(p);changed=1;}
        break;
    }
    if(p->tx>=0&&p->core.tx_len){
        ssize_t n=write(p->tx,p->core.tx,p->core.tx_len);
        if(n>0)wl_consume(&p->core,(size_t)n);
        else if(n<0&&errno!=EINTR&&errno!=EAGAIN&&errno!=EWOULDBLOCK){broken(p);changed=1;}
    }
    if(p->pid>0){
        int status=0;pid_t r=waitpid(p->pid,&status,WNOHANG);
        if(r==p->pid||(r<0&&errno==ECHILD)){
            if(r<0||!WIFEXITED(status)||WEXITSTATUS(status))p->failed=1;
            p->pid=0;p->finished=1;close_fd(&p->tx);close_fd(&p->rx);changed=1;
        }
    }
    if(p->core.dirty||p->core.ready_callbacks){changed=1;p->core.dirty=0;}
    return changed;
}
void peer_dispose(WlPeer *p){
    peer_cancel(p);
    if(p->pid>0){int status;(void)waitpid(p->pid,&status,WNOHANG);}
}
