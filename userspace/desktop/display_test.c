#include "display.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>
#define W 640
#define H 400
static uint32_t screen[W*H],upload[65536];
static unsigned presents,grabs,created,uploaded;
static int fail_present;
int mirage_error_to_errno(unsigned long r){return r==(unsigned long)-1?1:0;}
unsigned long mirage_input(unsigned long op,unsigned long a,unsigned long b){
    (void)a;(void)b;
    if(op==MIRAGE_INPUT_GRAB)++grabs;
    if(op==MIRAGE_INPUT_RELEASE)--grabs;
    return 0;
}
unsigned long mirage_gfx(unsigned long op,unsigned long a,unsigned long b,unsigned long c,unsigned long d,unsigned long e){
    (void)e;
    if(op==MIRAGE_GFX_INFO){struct mirage_gfx_info *g=(void *)a;*g=(struct mirage_gfx_info){W,H,W*4,32};return 0;}
    if(op==MIRAGE_GFX_CREATE){assert(a==sizeof upload);++created;return 1;}
    if(op==MIRAGE_GFX_DESTROY){assert(a==1);--created;return 0;}
    if(op==MIRAGE_GFX_UPLOAD){assert(a==1&&b==0&&d<=sizeof upload);memcpy(upload,(void *)c,d);uploaded+=(unsigned)d;return d;}
    if(op==MIRAGE_GFX_PRESENT){
        unsigned x=(unsigned)(c>>32),y=(unsigned)c,w=(unsigned)(d>>32),h=(unsigned)d;
        assert(a==1&&b==0&&x+w<=W&&y+h<=H&&w*h*4<=sizeof upload);
        if(fail_present){fail_present=0;return (unsigned long)-1;}
        for(unsigned i=0;i<h;++i)memcpy(screen+(y+i)*W+x,upload+i*w,w*4);
        ++presents;return 0;
    }
    return (unsigned long)-1;
}
typedef struct {uint32_t a,b;} Colors;
static void paint(Canvas *c,void *arg){
    Colors *v=arg;
    canvas_rect(c,(Rect){0,0,W,H},RGB(20,30,40));
    canvas_rect(c,(Rect){10,10,5,5},v->a);
    canvas_rect(c,(Rect){200,210,5,5},v->b);
}
int main(void){
    Display d;Colors v={RGB(50,60,70),RGB(80,90,100)};
    assert(!display_open(&d)&&d.front&&d.back&&grabs==1&&created==1);
    assert(!display_paint(&d,(Rect){0,0,W,H},paint,&v));
    assert(screen[10*W+10]==v.a&&screen[210*W+200]==v.b);
    unsigned count=presents;
    assert(!display_paint(&d,(Rect){10,10,5,5},paint,&v)&&presents==count);
    v.a=RGB(200,30,40);assert(!display_paint(&d,(Rect){10,10,5,5},paint,&v)&&presents==count+1);
    v.b=RGB(30,200,40);assert(!display_paint(&d,(Rect){200,210,5,5},paint,&v)&&presents==count+2);
    assert(screen[10*W+10]==v.a&&screen[210*W+200]==v.b&&!memcmp(screen,d.front,sizeof screen));
    /* Whole-screen invalidation with one changed tile is still just 100
     * bytes of actual upload, and a failed present triggers full recovery. */
    unsigned before=uploaded;v.a=RGB(30,20,10);
    assert(!display_paint(&d,(Rect){0,0,W,H},paint,&v)&&uploaded-before==100);
    v.a=RGB(100,200,20);fail_present=1;
    assert(display_paint(&d,(Rect){10,10,5,5},paint,&v)<0&&!d.frame_valid);
    assert(!display_paint(&d,(Rect){10,10,5,5},paint,&v)&&!memcmp(screen,d.front,sizeof screen));
    display_close(&d);assert(!grabs&&!created);
    puts("Aurora display mock: PASS (double-buffer sync, damage, unchanged-frame skip, lease cleanup)");
}
