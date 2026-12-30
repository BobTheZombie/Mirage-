#include "display.h"
#include <mirage/graphics.h>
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
    d->grabbed=1;return 0;
}
int display_input(struct mirage_key_event *events,unsigned count){
    unsigned long n=mirage_input(MIRAGE_INPUT_READ,(unsigned long)events,count);
    return failed(n)||n>count?-1:(int)n;
}
int display_paint(Display *d,Rect damage,Paint paint,void *ctx){
    Rect r=rect_intersect(damage,(Rect){0,0,d->width,d->height});
    if(!r.w||!r.h)return 0;
    if(!d->grabbed||!d->pixels||!d->handle)return -1;
    int rows=(int)(SCRATCH_BYTES/((unsigned)r.w*4u));
    if(rows<1)return -1;
    for(int y=r.y;y<r.y+r.h;){
        int h=r.y+r.h-y;if(h>rows)h=rows;
        Rect strip={r.x,y,r.w,h};Canvas c={strip,strip,d->pixels};
        size_t bytes=(size_t)r.w*(size_t)h*4;
        /* Always initialize the damage strip, even when a paint callback
         * does not cover the entire screen. Never reveal heap contents. */
        canvas_rect(&c,strip,DESK_BG);paint(&c,ctx);
        unsigned long v=mirage_gfx(MIRAGE_GFX_UPLOAD,d->handle,0,(unsigned long)d->pixels,bytes,0);
        if(failed(v)||v!=bytes)return -1;
        unsigned long ret=0;
        for(int attempt=0;attempt<4;++attempt){
            ret=mirage_gfx(MIRAGE_GFX_PRESENT,d->handle,0,mirage_gfx_pair((uint32_t)r.x,(uint32_t)y),
                          mirage_gfx_pair((uint32_t)r.w,(uint32_t)h),0);
            if(!failed(ret))break;
            if(mirage_error_to_errno(ret)!=EBUSY)return -1;
            desktop_sleep(2);
        }
        if(failed(ret))return -1;
        y+=h;
    }
    return 0;
}
