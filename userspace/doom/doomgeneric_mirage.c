/* SPDX-License-Identifier: GPL-2.0-or-later
 * Native platform adapter for the GPL DoomGeneric engine. No game data.
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <fcntl.h>
#include <errno.h>
#include "../desktop/doom_wire.h"
#include <mirage/graphics.h>
#include <mirage/input.h>
#include "doomgeneric.h"
#include "doomkeys.h"
#include "d_event.h"
#include "mouse_bridge.h"
#include "key_bridge.h"

#define FRAME_BYTES ((unsigned long)DOOMGENERIC_RESX * DOOMGENERIC_RESY * sizeof(pixel_t))
static unsigned long surface;
static uint32_t x, y;
static int grabbed,windowed;
static uint16_t window_pixels[DOOM_WIRE_PIXELS];
static unsigned char input_record[sizeof(DoomInput)];
static size_t input_received;
static unsigned char held[256], physical_down[65536];
static int resync, release_cursor;
static struct mouse_bridge mouse;
static int mouse_enabled=1;
static struct mirage_key_event input_batch[64];
static unsigned batch_pos,batch_len;
static int next_input(struct mirage_key_event *e);
static int failed(unsigned long r) { return mirage_error_to_errno(r) != 0; }
static void cleanup(void) {
    if(windowed){close(DOOM_WIRE_FD);windowed=0;}
    if (grabbed) { mirage_input(MIRAGE_INPUT_RELEASE,0,0); grabbed=0; }
    if (surface) {
        mirage_gfx(MIRAGE_GFX_DESTROY,surface,0,0,0,0);
        surface=0;
    }
}
static void fatal(const char *message) {
    cleanup();
    fprintf(stderr,"doom: %s\n",message);
    exit(1);
}
void DG_Init(void) {
    if(windowed){
        int f=fcntl(DOOM_WIRE_FD,F_GETFL);
        if(f<0||fcntl(DOOM_WIRE_FD,F_SETFL,f|O_NONBLOCK)<0||!DG_ScreenBuffer)fatal("desktop transport unavailable");
        memset(DG_ScreenBuffer,0,FRAME_BYTES);
        if(atexit(cleanup))fatal("could not register cleanup");
        return;
    }
    struct mirage_gfx_info info;
    unsigned long r = mirage_gfx(MIRAGE_GFX_INFO,(unsigned long)&info,0,0,0,0);
    if (failed(r) || info.width < DOOMGENERIC_RESX || info.height < DOOMGENERIC_RESY
        || info.bits_per_pixel != 32 || FRAME_BYTES > MIRAGE_GFX_MAX_TRANSFER)
        fatal("requires a native 32-bit Mirage framebuffer of at least 640x400");
    if (!DG_ScreenBuffer) fatal("screen allocation failed");
    memset(DG_ScreenBuffer,0,FRAME_BYTES);
    x=(uint32_t)(info.width-DOOMGENERIC_RESX)/2;
    y=(uint32_t)(info.height-DOOMGENERIC_RESY)/2;
    r=mirage_gfx(MIRAGE_GFX_CREATE,FRAME_BYTES,MIRAGE_GFX_SYSTEM,0,0,0);
    if (failed(r) || !r) fatal("graphics surface allocation failed (requires root)");
    surface=r;
    if (failed(mirage_input(MIRAGE_INPUT_GRAB,0,0))) fatal("foreground input grab failed");
    grabbed=1;
    if (atexit(cleanup)) fatal("could not register cleanup");
}
void DG_DrawFrame(void) {
    if(windowed){
        /* Send one complete fixed-size RGB565 frame. 320x200 is the
         * original logical raster; the compositor scales to its client. */
        for(unsigned yy=0;yy<DOOM_WIRE_H;++yy)
            for(unsigned xx=0;xx<DOOM_WIRE_W;++xx)
                window_pixels[yy*DOOM_WIRE_W+xx]=doom_pack_pixel(DG_ScreenBuffer[(yy*DOOMGENERIC_RESY/DOOM_WIRE_H)*DOOMGENERIC_RESX+xx*DOOMGENERIC_RESX/DOOM_WIRE_W]);
        size_t sent=0;unsigned stalls=0;
        while(sent<DOOM_WIRE_BYTES){
            size_t n=DOOM_WIRE_BYTES-sent;if(n>4096)n=4096;
            ssize_t w=write(DOOM_WIRE_FD,(const unsigned char *)window_pixels+sent,n);
            if(w>0){sent+=(size_t)w;stalls=0;continue;}
            if(w<0&&errno==EINTR){if(++stalls>=3000)fatal("desktop frame interrupted");continue;}
            if(w<0&&(errno==EAGAIN||errno==EWOULDBLOCK)&&++stalls<3000){DG_SleepMs(1);continue;}
            fatal("desktop frame channel closed or stalled");
        }
        return;
    }
    unsigned long r=mirage_gfx(MIRAGE_GFX_UPLOAD,surface,0,(unsigned long)DG_ScreenBuffer,FRAME_BYTES,0);
    if (failed(r) || r!=FRAME_BYTES) fatal("pixel upload failed");
    r=mirage_gfx(MIRAGE_GFX_PRESENT,surface,0,mirage_gfx_pair(x,y),
                 mirage_gfx_pair(DOOMGENERIC_RESX,DOOMGENERIC_RESY),0);
    if (failed(r)) fatal("framebuffer present failed");
}
void DG_SleepMs(uint32_t ms) {
    struct timespec t={(time_t)(ms/1000), (long)(ms%1000)*1000000L};
    nanosleep(&t,0);
}
uint32_t DG_GetTicksMs(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC,&t)) fatal("monotonic clock unavailable");
    return (uint32_t)((uint64_t)t.tv_sec*1000+(uint64_t)t.tv_nsec/1000000);
}
void DG_SetWindowTitle(const char *title) { (void)title; }
static int next_input(struct mirage_key_event *e) {
    if(windowed){
        for(int n=0;n<8&&input_received<sizeof input_record;++n){
            ssize_t got=read(DOOM_WIRE_FD,input_record+input_received,sizeof input_record-input_received);
            if(got>0){input_received+=(size_t)got;continue;}
            if(got<0&&errno==EINTR)continue;
            if(got<0&&(errno==EAGAIN||errno==EWOULDBLOCK))return 0;
            fatal("desktop input channel closed");
        }
        if(input_received!=sizeof input_record)return 0;
        DoomInput event;memcpy(&event,input_record,sizeof event);input_received=0;
        *e=(struct mirage_key_event){event.type,event.code,event.value,0};
        return 1;
    }
    if(batch_pos==batch_len){
        unsigned long n=mirage_input(MIRAGE_INPUT_READ,(unsigned long)input_batch,64);
        if(failed(n)||n>64)fatal("input ownership lost");
        batch_pos=0;batch_len=(unsigned)n;
        if(!n)return 0;
    }
    *e=input_batch[batch_pos++];return 1;
}
int DG_GetKey(int *pressed, unsigned char *key) {
    for (int i=0;i<128;i++) {
        if (resync) {
            while (release_cursor<256) {
                int c=release_cursor++;
                if (held[c]) { held[c]=0; *pressed=0; *key=(unsigned char)c; return 1; }
            }
            resync=0;
        }
        struct mirage_key_event e;
        if (!next_input(&e))return 0;
        if (e.type==MIRAGE_INPUT_RESYNC) {memset(physical_down,0,sizeof(physical_down));resync=1;release_cursor=0;mouse_resync(&mouse);continue;}
        if(e.type==MIRAGE_INPUT_MOUSE){
            if(mouse_enabled)mouse_sample(&mouse,e.code,mirage_mouse_dx(&e),mirage_mouse_dy(&e));
            continue;
        }
        if (e.type!=MIRAGE_INPUT_KEY) continue;
        unsigned char c=doom_key(e.code);
        if (!c || physical_down[e.code]==(e.value!=0)) continue;
        physical_down[e.code]=(e.value!=0);
        /* Escape hatch if the engine is stuck in a menu; normal F10 quit works. */
        if (c==KEY_ESCAPE && e.value && held[KEY_RCTRL]) exit(0);
        if(e.value){if(held[c]++ != 0) continue;}
        else {if(!held[c] || --held[c] != 0) continue;}
        *pressed=(e.value!=0); *key=c; return 1;
    }
    return 0;
}
/* Deliver native key events and a single coalesced pointer event per tic.
 * The pinned engine's vanilla shift table has non-US punctuation and its
 * event loop stops at the first key release. Keep actions unshifted and
 * produce US menu/save-name text independently from the action code. */
void __wrap_I_GetEvent(void) {
    static int caps;
    int pressed;unsigned char key;
    for(int i=0;i<32 && DG_GetKey(&pressed,&key);++i){
        if(pressed && key==KEY_CAPSLOCK)caps=!caps;
        event_t e={0};
        e.type=pressed?ev_keydown:ev_keyup;
        e.data1=key;
        if(pressed)e.data2=doom_typed(key,held[KEY_RSHIFT]!=0,caps);
        D_PostEvent(&e);
    }
    event_t e={0};e.type=ev_mouse;
    if(mouse_enabled && mouse_tick(&mouse,&e.data1,&e.data2,&e.data3))D_PostEvent(&e);
}
/* The upstream non-SDL I_Quit runs registered engine shutdown hooks but
 * returns instead of exiting; on Mirage the foreground session must end. */
extern void __real_I_Quit(void);
void __wrap_I_Quit(void) { __real_I_Quit(); exit(0); }
int main(int argc,char **argv) {
    /* Strip the private compositor option before the upstream parser. */
    if(argc>1&&!strcmp(argv[1],"--mirage-window")){
        windowed=1;for(int i=1;i<argc;++i)argv[i]=argv[i+1];--argc;
    }
    if(argc==2 && !strcmp(argv[1],"--mirage-smoke")){
        DG_ScreenBuffer=malloc(FRAME_BYTES);
        DG_Init();
        uint32_t start=DG_GetTicksMs();
        int pressed; unsigned char key;
        do {
            for(unsigned y0=0;y0<DOOMGENERIC_RESY;y0++)
                for(unsigned x0=0;x0<DOOMGENERIC_RESX;x0++)
                    DG_ScreenBuffer[y0*DOOMGENERIC_RESX+x0]=((x0/3u)&255)<<16 | ((y0/2u)&255)<<8 | ((x0^y0)&255);
            DG_DrawFrame();
            while(DG_GetKey(&pressed,&key)) {}
            DG_SleepMs(20);
        }while((uint32_t)(DG_GetTicksMs()-start)<300);
        cleanup(); free(DG_ScreenBuffer);
        puts("doom: PASS (frame/input transport and monotonic clock; no WAD)");
        return 0;
    }
    /* Native pointer enabled by default; explicit -nomouse remains available. */
    for(int i=1;i<argc;i++)if(!strcmp(argv[i],"-nomouse"))mouse_enabled=0;
    extern int usemouse,key_fire,key_use,key_strafeleft,key_straferight;
    usemouse=mouse_enabled;
    /* DoomGeneric defaults use abstract mobile action codes, while the
     * config file's PC scan-code table uses real Ctrl/Space/A/D keys.
     * Choose PC defaults before config loading; preserve custom bindings. */
    if(key_fire==KEY_FIRE)key_fire=KEY_RCTRL;
    if(key_use==KEY_USE)key_use=' ';
    if(key_strafeleft==KEY_STRAFE_L)key_strafeleft='a';
    if(key_straferight==KEY_STRAFE_R)key_straferight='d';
    /* Native HDA effects are registered in i_sound; music is disabled. */
    doomgeneric_Create(argc,argv);
    usemouse=mouse_enabled;
    for (;;) doomgeneric_Tick();
}
