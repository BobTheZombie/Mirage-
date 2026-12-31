#define _POSIX_C_SOURCE 200809L
#include "doom_peer.h"
#include <assert.h>
#include <signal.h>
#include <stdlib.h>
#include <time.h>
#include <unistd.h>
#include <errno.h>
#include <string.h>
#include <stdio.h>

static void delay(void){struct timespec t={0,1000000};nanosleep(&t,0);}
static int mock_client(void){
    static uint16_t frame[DOOM_WIRE_PIXELS];
    for(unsigned i=0;i<DOOM_WIRE_PIXELS;++i)frame[i]=doom_pack_pixel(i&1?0xff0000:0x00ff00);
    /* Deliberately fragment the frame. */
    const unsigned char *bytes=(const unsigned char *)frame;
    size_t offset=0;
    while(offset<sizeof frame){
        size_t count=sizeof frame-offset;if(count>1631)count=1631;
        ssize_t n=write(DOOM_WIRE_FD,bytes+offset,count);
        if(n<=0)return 2;
        offset+=(size_t)n;
    }
    DoomInput ev={0};offset=0;
    while(offset<sizeof ev){
        ssize_t n=read(DOOM_WIRE_FD,(unsigned char *)&ev+offset,sizeof ev-offset);
        if(n<=0)return 3;
        offset+=(size_t)n;
    }
    return ev.type==DOOM_WIRE_KEY&&ev.code==0x261&&ev.value==1?0:4;
}
int main(int argc,char **argv){
    if(argc>1&&!strcmp(argv[1],"--mirage-window"))return mock_client();
    signal(SIGPIPE,SIG_IGN);
    DoomPeer *p=calloc(1,sizeof *p);assert(p);
    assert(doom_pack_pixel(0xff0000)==0xf800&&doom_unpack_pixel(0x07e0)==0x00ff00);
    assert(!doom_peer_open(p,argv[0],0));
    assert(!doom_peer_input(p,(DoomInput){DOOM_WIRE_KEY,0x261,1}));
    for(int i=0;i<5000&&p->pid>0;++i){doom_peer_tick(p);delay();}
    assert(p->finished&&!p->failed&&p->frames==1&&p->ready);
    assert(p->pixels[0]==0x00ff00&&p->pixels[1]==0xff0000);
    doom_peer_dispose(p);free(p);
    puts("Aurora Doom transport: PASS (separate child, fragmented frame, input, reap)");
    return 0;
}
