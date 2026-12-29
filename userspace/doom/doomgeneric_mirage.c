/* SPDX-License-Identifier: GPL-2.0-or-later
 * Native platform adapter for the GPL DoomGeneric engine. No game data.
 */
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <mirage/graphics.h>
#include <mirage/input.h>
#include "doomgeneric.h"
#include "doomkeys.h"
#include "d_event.h"
#include "mouse_bridge.h"

#define FRAME_BYTES ((unsigned long)DOOMGENERIC_RESX * DOOMGENERIC_RESY * sizeof(pixel_t))
static unsigned long surface;
static uint32_t x, y;
static int grabbed;
static unsigned char held[256], physical_down[65536];
static int resync, release_cursor;
static struct mouse_bridge mouse;
static int mouse_enabled=1;
static struct mirage_key_event input_batch[64];
static unsigned batch_pos,batch_len;
static int next_input(struct mirage_key_event *e);
static int failed(unsigned long r) { return mirage_error_to_errno(r) != 0; }
static void cleanup(void) {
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
static unsigned char translate(uint16_t code) {
    if ((code&0xff00)==0x0200) return (unsigned char)code;
    static const unsigned char function_keys[]={0,KEY_F1,KEY_F2,KEY_F3,KEY_F4,KEY_F5,KEY_F6,KEY_F7,KEY_F8,KEY_F9,KEY_F10,KEY_F11,KEY_F12};
    if ((code&0xff00)==0x0300 && (code&255)<sizeof(function_keys)) return function_keys[code&255];
    switch(code) {
        case 0x4800:return KEY_UPARROW; case 0x5000:return KEY_DOWNARROW;
        case 0x4b00:return KEY_LEFTARROW; case 0x4d00:return KEY_RIGHTARROW;
        case 0x01:return KEY_ESCAPE; case 0x1c:return KEY_ENTER;
        case 0x0e:return KEY_BACKSPACE; case 0x0f:return KEY_TAB;
        case 0x002a:case 0x0036:return KEY_RSHIFT;
        case 0x001d:case 0x011d:return KEY_RCTRL;
        case 0x0038:case 0x0138:return KEY_RALT;
        case 0x4700:return KEY_HOME; case 0x4f00:return KEY_END;
        case 0x4900:return KEY_PGUP; case 0x5100:return KEY_PGDN;
        case 0x5200:return KEY_INS; case 0x5300:return KEY_DEL;
        default:return 0;
    }
}
static int next_input(struct mirage_key_event *e) {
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
        unsigned char c=translate(e.code);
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
/* DoomGeneric's keyboard callback is consumed by I_GetEvent. Keep that
 * code intact and emit one accumulated relative-pointer event per tic,
 * because multiple engine mouse events can overwrite earlier deltas. */
extern void __real_I_GetEvent(void);
void __wrap_I_GetEvent(void) {
    __real_I_GetEvent();
    event_t e={0};e.type=ev_mouse;
    if(mouse_enabled && mouse_tick(&mouse,&e.data1,&e.data2,&e.data3))D_PostEvent(&e);
}
/* The upstream non-SDL I_Quit runs registered engine shutdown hooks but
 * returns instead of exiting; on Mirage the foreground session must end. */
extern void __real_I_Quit(void);
void __wrap_I_Quit(void) { __real_I_Quit(); exit(0); }
int main(int argc,char **argv) {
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
        puts("doom: PASS (native display, input grab, monotonic clock; no WAD)");
        return 0;
    }
    /* Native pointer enabled by default; explicit -nomouse remains available. */
    for(int i=1;i<argc;i++)if(!strcmp(argv[i],"-nomouse"))mouse_enabled=0;
    extern int usemouse;
    usemouse=mouse_enabled;
    /* The build intentionally has no sound/music backend or bundled WAD. */
    doomgeneric_Create(argc,argv);
    for (;;) doomgeneric_Tick();
}
