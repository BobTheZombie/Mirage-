#define _GNU_SOURCE 1
#include "peer.h"
#include <unistd.h>
#include <fcntl.h>
#include <signal.h>
#include <sys/wait.h>
#include <sys/socket.h>
#include <errno.h>
#include <string.h>
static void close_fd(int *fd){if(*fd>=0){close(*fd);*fd=-1;}}
static int nonblock(int fd){int f=fcntl(fd,F_GETFL);return f<0?-1:fcntl(fd,F_SETFL,f|O_NONBLOCK);}
int peer_open(WlPeer *p,const char *program){
    memset(p,0,sizeof *p);p->rx=p->tx=-1;wl_init(&p->core);
    int pair[2];if(socketpair(AF_UNIX,SOCK_STREAM|SOCK_CLOEXEC,0,pair)<0)return -1;
    if(nonblock(pair[0])){close(pair[0]);close(pair[1]);return -1;}
    int tx=fcntl(pair[0],F_DUPFD_CLOEXEC,3);
    if(tx<0){close(pair[0]);close(pair[1]);return -1;}
    pid_t pid=fork();
    if(pid==0){
        signal(SIGPIPE,SIG_DFL);
        close(pair[0]);close(tx);
        if(dup2(pair[1],0)<0||dup2(pair[1],1)<0)_exit(126);
        if(pair[1]>2)close(pair[1]);
        int null=open("/dev/null",O_WRONLY);
        if(null<0||dup2(null,2)<0)_exit(126);
        if(null>2)close(null);
        char *args[]={(char *)program,0};execv(program,args);_exit(127);
    }
    close(pair[1]);
    if(pid<0){close(pair[0]);close(tx);return -1;}
    p->pid=pid;p->rx=pair[0];p->tx=tx;return 0;
}
void peer_cancel(WlPeer *p){
    p->closing=1;close_fd(&p->rx);close_fd(&p->tx);
    if(p->pid>0)(void)kill(p->pid,SIGKILL);
}
void peer_request_close(WlPeer *p){
    if(p->pid<=0||!p->core.toplevel||wl_toplevel_close(&p->core)){peer_cancel(p);return;}
    p->closing=1;p->close_ticks=100;
}
static void broken(WlPeer *p){p->failed=1;close_fd(&p->rx);close_fd(&p->tx);if(p->pid>0)(void)kill(p->pid,SIGKILL);}
int peer_tick(WlPeer *p){
    int changed=0;
    if(p->core.failed){broken(p);changed=1;}
    if(p->closing&&p->close_ticks&&!--p->close_ticks)peer_cancel(p);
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
