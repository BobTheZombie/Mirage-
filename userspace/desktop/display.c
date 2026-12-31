#include "display.h"
#ifndef AURORA_DISPLAY_TEST
#include <mirage/graphics.h>
#endif
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <errno.h>
#define SCRATCH_BYTES (256u*1024u)
static int failed(unsigned long r){return mirage_error_to_errno(r)!=0;}
void desktop_sleep(unsigned ms){struct timespec t={(time_t)(ms/1000),(long)(ms%1000)*1000000L};nanosleep(&t,0);}
uint64_t desktop_ticks(void){struct timespec t;if(clock_gettime(CLOCK_MONOTONIC,&t))return 0;return (uint64_t)t.tv_sec*1000u+(uint64_t)t.tv_nsec/1000000u;}
void display_close(Display *d){
    if(d->grabbed){mirage_input(MIRAGE_INPUT_RELEASE,0,0);d->grabbed=0;}
    if(d->handle){mirage_gfx(MIRAGE_GFX_DESTROY,d->handle,0,0,0,0);d->handle=0;}
    free(d->pixels);d->pixels=0;
    free(d->front);free(d->back);d->front=d->back=0;d->frame_valid=0;
}
int display_open(Display *d){
    struct mirage_gfx_info g;memset(d,0,sizeof *d);
    if(failed(mirage_gfx(MIRAGE_GFX_INFO,(unsigned long)&g,0,0,0,0))||g.bits_per_pixel!=32||
       g.width<640||g.height<400||g.width>4096||g.height>2160||g.pitch<g.width*4)return -1;
    d->width=(int)g.width;d->height=(int)g.height;
    d->pixels=malloc(SCRATCH_BYTES);if(!d->pixels)return -1;
    unsigned long h=mirage_gfx(MIRAGE_GFX_CREATE,SCRATCH_BYTES,MIRAGE_GFX_SYSTEM,0,0,0);
    if(failed(h)||!h){display_close(d);return -1;}
    d->handle=h;
    if(failed(mirage_input(MIRAGE_INPUT_GRAB,0,0))){display_close(d);return -1;}
    d->grabbed=1;
    /* Two complete software frames, capped at 16 MiB each. Large modes or
     * memory pressure retain the original bounded strip renderer. */
    size_t bytes=(size_t)d->width*d->height*4;
    if(bytes<=16u*1024u*1024u){
        d->front=calloc(1,bytes);d->back=calloc(1,bytes);
        if(!d->front||!d->back){free(d->front);free(d->back);d->front=d->back=0;}
    }
    return 0;
}
int display_input(struct mirage_key_event *events,unsigned count){
    unsigned long n=mirage_input(MIRAGE_INPUT_READ,(unsigned long)events,count);
    return failed(n)||n>count?-1:(int)n;
}
int display_paint(Display *d,Rect damage,Paint paint,void *ctx){
    Rect r=rect_intersect(damage,(Rect){0,0,d->width,d->height});
    if(!r.w||!r.h)return 0;
    if(!d->grabbed||!d->pixels||!d->handle)return -1;
    if(d->back){
        if(!d->frame_valid)r=(Rect){0,0,d->width,d->height};
        else{
            Rect p=d->previous;
            for(int y=p.y;y<p.y+p.h;++y)memcpy(d->back+(size_t)y*d->width+p.x,d->front+(size_t)y*d->width+p.x,(size_t)p.w*4);
        }
        Canvas frame={{0,0,d->width,d->height},r,d->back};
        canvas_rect(&frame,r,DESK_BG);paint(&frame,ctx);
    }
    int rows=(int)(SCRATCH_BYTES/((unsigned)r.w*4u));
    if(rows<1)return -1;
    for(int y=r.y;y<r.y+r.h;){
        int h=r.y+r.h-y;if(h>rows)h=rows;
        Rect strip={r.x,y,r.w,h};Canvas c={strip,strip,d->pixels};
        Rect send=strip;
        /* A large bounding damage rectangle (e.g. a cursor jumping from
         * one edge of the screen to another) often contains unchanged
         * pixels. Send only the actual changed bounding box in each strip,
         * keeping upload pitch tightly packed for the native present ABI. */
        if(d->back){
            if(d->frame_valid){
                int x0=r.w,x1=0,y0=h,y1=0;
                for(int row=0;row<h;++row){
                    size_t off=(size_t)(y+row)*d->width+r.x;
                    const uint32_t *old=d->front+off,*next=d->back+off;
                    if(!memcmp(old,next,(size_t)r.w*4))continue;
                    int lo=0,hi=r.w;
                    while(lo<hi&&old[lo]==next[lo])++lo;
                    while(hi>lo&&old[hi-1]==next[hi-1])--hi;
                    if(lo<x0)x0=lo;
                    if(hi>x1)x1=hi;
                    if(row<y0)y0=row;
                    y1=row+1;
                }
                if(y1<=y0){y+=h;continue;}
                send=(Rect){r.x+x0,y+y0,x1-x0,y1-y0};
            }
            for(int row=0;row<send.h;++row){
                size_t off=(size_t)(send.y+row)*d->width+send.x;
                memcpy(d->pixels+(size_t)row*send.w,d->back+off,(size_t)send.w*4);
            }
        }else{canvas_rect(&c,strip,DESK_BG);paint(&c,ctx);}
        size_t bytes=(size_t)send.w*(size_t)send.h*4;
        unsigned long v=mirage_gfx(MIRAGE_GFX_UPLOAD,d->handle,0,(unsigned long)d->pixels,bytes,0);
        if(failed(v)||v!=bytes){d->frame_valid=0;return -1;}
        unsigned long ret=0;
        for(int attempt=0;attempt<4;++attempt){
            ret=mirage_gfx(MIRAGE_GFX_PRESENT,d->handle,0,mirage_gfx_pair((uint32_t)send.x,(uint32_t)send.y),
                          mirage_gfx_pair((uint32_t)send.w,(uint32_t)send.h),0);
            if(!failed(ret))break;
            if(mirage_error_to_errno(ret)!=EBUSY){d->frame_valid=0;return -1;}
            desktop_sleep(2);
        }
        if(failed(ret)){d->frame_valid=0;return -1;}
        y+=h;
    }
    if(d->back){uint32_t *old=d->front;d->front=d->back;d->back=old;d->previous=r;d->frame_valid=1;}
    return 0;
}
