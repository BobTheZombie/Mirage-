#define _GNU_SOURCE 1
#include "doom_peer.h"
#include <unistd.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <fcntl.h>
#include <signal.h>
#include <errno.h>
#include <string.h>

static void close_fd(DoomPeer *p){if(p->fd>=0){close(p->fd);p->fd=-1;}}
int doom_peer_open(DoomPeer *p,const char *program,const char *wad){
    memset(p,0,sizeof *p);p->fd=-1;
    int pair[2];
    if(socketpair(AF_UNIX,SOCK_STREAM|SOCK_CLOEXEC,0,pair)<0)return -1;
    int f=fcntl(pair[0],F_GETFL);
    if(f<0||fcntl(pair[0],F_SETFL,f|O_NONBLOCK)<0){close(pair[0]);close(pair[1]);return -1;}
    pid_t pid=fork();
    if(pid==0){
        signal(SIGPIPE,SIG_DFL);
        close(pair[0]);
        if(pair[1]!=DOOM_WIRE_FD){
            if(dup2(pair[1],DOOM_WIRE_FD)<0)_exit(126);
            close(pair[1]);
        }
        if(fcntl(DOOM_WIRE_FD,F_SETFD,0)<0)_exit(126);
        int null=open("/dev/null",O_RDWR);
        if(null<0||dup2(null,0)<0||dup2(null,1)<0||dup2(null,2)<0)_exit(126);
        if(null>2&&null!=DOOM_WIRE_FD)close(null);
        char *args[]={(char *)program,"--mirage-window",wad?"-iwad":"--mirage-smoke",(char *)wad,0};
        execv(program,args);_exit(127);
    }
    close(pair[1]);
    if(pid<0){close(pair[0]);return -1;}
    p->pid=pid;p->fd=pair[0];return 0;
}
int doom_peer_input(DoomPeer *p,DoomInput e){
    if(p->fd<0||p->closing||!p->pid)return -1;
    /* Never split framing on overflow: drain the queued bytes, then send
     * a resync before accepting any more input. */
    if(p->resync_pending||sizeof p->tx-p->tx_len<sizeof e){
        p->resync_pending=1;return -1;
    }
    memcpy(p->tx+p->tx_len,&e,sizeof e);p->tx_len+=sizeof e;return 0;
}
void doom_peer_cancel(DoomPeer *p){
    p->closing=1;close_fd(p);
    if(p->pid>0)(void)kill(p->pid,SIGKILL);
}
static void broken(DoomPeer *p){p->failed=1;close_fd(p);if(p->pid>0)(void)kill(p->pid,SIGKILL);}
int doom_peer_tick(DoomPeer *p){
    int changed=0;
    if(p->fd>=0){
        /* Kernel local pipes are 4 KiB; bound work to 64 reads per tick.
         * Never expose a partially received frame to the compositor. */
        for(int n=0;n<64;++n){
            size_t left=DOOM_WIRE_BYTES-p->received;
            if(left>4096)left=4096;
            ssize_t got=read(p->fd,(unsigned char *)p->incoming+p->received,left);
            if(got>0){
                p->received+=(size_t)got;
                if(p->received==DOOM_WIRE_BYTES){
                    for(unsigned i=0;i<DOOM_WIRE_PIXELS;++i)p->pixels[i]=doom_unpack_pixel(p->incoming[i]);
                    p->received=0;p->ready=1;++p->frames;changed=1;
                }
                continue;
            }
            if(got==0){close_fd(p);break;}
            if(errno==EINTR)continue;
            if(errno!=EAGAIN&&errno!=EWOULDBLOCK){broken(p);changed=1;}
            break;
        }
    }
    if(p->fd>=0){
        if(!p->tx_len&&p->resync_pending){
            DoomInput reset={DOOM_WIRE_RESYNC,0,0};
            memcpy(p->tx,&reset,sizeof reset);p->tx_len=sizeof reset;p->resync_pending=0;
        }
        if(p->tx_len){
            ssize_t n=write(p->fd,p->tx,p->tx_len);
            if(n>0){memmove(p->tx,p->tx+n,p->tx_len-(size_t)n);p->tx_len-=(size_t)n;}
            else if(n<0&&errno!=EAGAIN&&errno!=EWOULDBLOCK&&errno!=EINTR){broken(p);changed=1;}
        }
    }
    if(p->pid>0){
        int status=0;pid_t r=waitpid(p->pid,&status,WNOHANG);
        if(r==p->pid||(r<0&&errno==ECHILD)){
            if(!p->closing&&(r<0||!WIFEXITED(status)||WEXITSTATUS(status)))p->failed=1;
            p->pid=0;p->finished=1;close_fd(p);changed=1;
        }
    }
    return changed;
}
void doom_peer_dispose(DoomPeer *p){
    doom_peer_cancel(p);
    if(p->pid>0){int status;(void)waitpid(p->pid,&status,WNOHANG);}
}
