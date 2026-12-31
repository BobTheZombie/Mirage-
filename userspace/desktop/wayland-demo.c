#include "wayland.h"
#include <unistd.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include <stdint.h>
static int write_all(const void *buf,size_t n){
    const char *p=buf;
    while(n){ssize_t r=write(1,p,n);if(r<0&&errno==EINTR)continue;if(r<=0)return -1;p+=r;n-=(size_t)r;}
    return 0;
}
static int read_all(void *buf,size_t n){
    char *p=buf;
    while(n){ssize_t r=read(0,p,n);if(r<0&&errno==EINTR)continue;if(r<=0)return -1;p+=r;n-=(size_t)r;}
    return 0;
}
static int request(uint32_t id,uint16_t op,const uint32_t *a,size_t n){
    uint8_t buf[64];size_t bytes=wl_message(buf,sizeof buf,id,op,a,n);
    return !bytes||write_all(buf,bytes);
}
static int receive(uint8_t *buf,size_t cap,size_t *n){
    if(read_all(buf,8))return -1;
    *n=wl_u32(buf+4)>>16;
    if(*n<8||*n>cap||(*n&3))return -1;
    return read_all(buf+8,*n-8);
}
int main(void){
    uint32_t id=2;
    if(request(1,1,&id,1))return 1;
    id=3;if(request(1,0,&id,1))return 1;
    unsigned comp=0,factory=0,shell=0,output=0,seat=0;uint8_t out[256];size_t n;
    for(unsigned i=0;i<8;++i){
        if(receive(out,sizeof out,&n))return 1;
        if(wl_u32(out)==3)break;
        if(wl_u32(out)==2&&n>=20){
            unsigned len=wl_u32(out+12);
            if(len&&len<=n-20&&out[16+len-1]==0){
                if(!strcmp((char *)out+16,"wl_compositor"))comp=wl_u32(out+8);
                if(!strcmp((char *)out+16,"mirage_buffer_factory_v1"))factory=wl_u32(out+8);
                if(!strcmp((char *)out+16,"xdg_wm_base"))shell=wl_u32(out+8);
                if(!strcmp((char *)out+16,"wl_output"))output=wl_u32(out+8);
                if(!strcmp((char *)out+16,"wl_seat"))seat=wl_u32(out+8);
            }
        }
    }
    if(!comp||!factory||!shell)return 1;
    n=wl_bind(out,sizeof out,2,comp,"wl_compositor",4);if(!n||write_all(out,n))return 1;
    n=wl_bind(out,sizeof out,2,factory,"mirage_buffer_factory_v1",5);if(!n||write_all(out,n))return 1;
    n=wl_bind(out,sizeof out,2,shell,"xdg_wm_base",9);if(!n||write_all(out,n))return 1;
    if(output){n=wl_bind(out,sizeof out,2,output,"wl_output",12);if(!n||write_all(out,n))return 1;}
    if(seat){n=wl_bind(out,sizeof out,2,seat,"wl_seat",13);if(!n||write_all(out,n))return 1;id=14;if(request(13,0,&id,1))return 1;}
    id=6;if(request(4,0,&id,1))return 1;
    uint32_t role[]={10,6};
    if(request(9,2,role,2))return 1;
    id=11;if(request(10,1,&id,1)||request(6,6,0,0))return 1;
    unsigned serial=0;
    for(unsigned i=0;i<12;++i){if(receive(out,sizeof out,&n))return 1;if(wl_u32(out)==10&&n==12){serial=wl_u32(out+8);break;}}
    if(!serial||request(10,4,&serial,1))return 1;
    const unsigned w=96,h=64;
    size_t bytes=24+w*h*4;uint8_t *m=malloc(bytes);if(!m)return 1;
    wl_put32(m,5);wl_put32(m+4,(uint32_t)bytes<<16);wl_put32(m+8,7);wl_put32(m+12,w);wl_put32(m+16,h);wl_put32(m+20,w*h*4);
    for(unsigned y=0;y<h;++y)for(unsigned x=0;x<w;++x){
        unsigned r=24+x*2,g=66+y*2,b=122+x/2;
        int dx=(int)x-48,dy=(int)y-32;
        if(dx*dx+dy*dy<340){r=113;g=224;b=201;}
        if(dx*dx+dy*dy<210){r=24;g=55;b=83;}
        wl_put32(m+24+(y*w+x)*4,r<<16|g<<8|b);
    }
    int err=write_all(m,bytes);free(m);if(err)return 1;
    uint32_t attach[]={7,0,0},damage[]={0,0,w,h};id=8;
    if(request(6,1,attach,3)||request(6,2,damage,4)||request(6,3,&id,1)||request(6,6,0,0))return 1;
    /* Only exit after the server reports the presented frame callback. */
    unsigned done=0;
    for(unsigned i=0;i<16;++i){
        if(receive(out,sizeof out,&n))return 1;
        if(wl_u32(out)==8&&n==12)done=1;
        if(done&&wl_u32(out)==1&&(wl_u32(out+4)&0xffff)==1&&n==12&&wl_u32(out+8)==8)return 0;
    }
    return 1;
}
