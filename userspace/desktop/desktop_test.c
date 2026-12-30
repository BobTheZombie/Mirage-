#define _POSIX_C_SOURCE 200809L
#include "wm.h"
#include "canvas.h"
#include "keys.h"
#include "apps.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
static Action pointer(Wm *s,int x,int y,unsigned buttons){
    return wm_pointer(s,x-s->px,y-s->py,buttons);
}
static Action click(Wm *s,int x,int y){
    (void)pointer(s,x,y,0);Action a=pointer(s,x,y,1);(void)pointer(s,x,y,0);return a;
}
static void test_windows(void){
    Wm s;wm_init(&s,1024,768);
    int a=wm_create(&s,APP_TERMINAL),b=wm_create(&s,APP_FILES);
    assert(a==0&&b==1&&s.focus==b);
    Rect r=s.windows[b].box;
    pointer(&s,r.x+20,r.y+12,0);pointer(&s,r.x+20,r.y+12,1);
    assert(s.capture==b);
    pointer(&s,r.x+60,r.y+42,1);pointer(&s,r.x+60,r.y+42,0);
    assert(s.windows[b].box.x==r.x+40&&s.windows[b].box.y==r.y+30);
    r=s.windows[b].box;pointer(&s,r.x+r.w-5,r.y+r.h-5,0);
    pointer(&s,r.x+r.w-5,r.y+r.h-5,1);assert(s.resize);
    pointer(&s,r.x+r.w+45,r.y+r.h+45,1);pointer(&s,r.x+r.w+45,r.y+r.h+45,0);
    assert(s.windows[b].box.w==r.w+50&&s.windows[b].box.h==r.h+50);
    r=s.windows[b].box;click(&s,r.x+r.w-75,r.y+12);
    assert(s.windows[b].minimized&&s.focus==a);
    Rect task=wm_task(&s,b);click(&s,task.x+5,task.y+5);
    assert(!s.windows[b].minimized&&s.focus==b);
    r=s.windows[b].box;click(&s,r.x+r.w-45,r.y+12);
    assert(s.windows[b].maximized&&s.windows[b].box.w==1024);
    r=s.windows[b].box;click(&s,r.x+r.w-45,r.y+12);
    assert(!s.windows[b].maximized&&s.windows[b].box.w<1024);
    wm_cycle(&s);assert(s.focus==a);wm_focus(&s,b);assert(s.focus==b);
    Rect client=wm_client(&s.windows[b]);assert(click(&s,client.x+4,client.y+4).type==ACT_CLIENT);
    r=s.windows[b].box;assert(click(&s,r.x+r.w-10,r.y+12).type==ACT_CLOSE);
    wm_close(&s,b);assert(!s.windows[b].used&&s.count==1&&s.focus==a);
    Rect button=wm_top_button(&s,0);wm_resync(&s);
    assert(pointer(&s,button.x+5,button.y+5,1).type==ACT_NONE);
    pointer(&s,button.x+5,button.y+5,0);
    assert(click(&s,button.x+5,button.y+5).type==ACT_TERMINAL);
    wm_pointer(&s,32767,-32768,0);assert(s.px==1023&&s.py==0);
    Rect d=wm_take_damage(&s);assert(d.x>=0&&d.y>=0&&d.x+d.w<=s.width&&d.y+d.h<=s.height);
    wm_init(&s,640,400);
    for(int i=0;i<WM_MAX;++i){
        assert(wm_create(&s,APP_SYSTEM)==i);
        r=s.windows[i].box;
        assert(r.x>=0&&r.y>=WM_TOP&&r.x+r.w<=640&&r.y+r.h<=400-WM_BOTTOM);
        task=wm_task(&s,i);assert(task.x+task.w<=640);
    }
    assert(wm_create(&s,APP_FILES)<0);
}
static void test_canvas(void){
    uint32_t buf[66];for(int i=0;i<66;++i)buf[i]=0xdeadbeef;
    Canvas c={{100,100,8,8},{101,101,6,6},buf+1};
    canvas_rect(&c,(Rect){90,90,30,30},ACCENT);
    canvas_cursor(&c,98,98);
    canvas_text(&c,(Rect){100,100,8,8},"A",TEXT,1);
    assert(buf[0]==0xdeadbeef&&buf[65]==0xdeadbeef);
    for(int i=0;i<8;++i)assert(buf[1+i]==0xdeadbeef&&buf[57+i]==0xdeadbeef);
    assert(buf[10]!=0xdeadbeef);
}
static void test_keys(void){
    Keys k={0};
    assert(keys_text(&k,0x261,1)=='a');assert(keys_text(&k,0x261,0)==0);
    keys_text(&k,0x2a,1);assert(keys_text(&k,0x261,1)=='A');
    assert(keys_text(&k,0x231,1)=='!');assert(keys_text(&k,0x22f,1)=='?');
    keys_text(&k,0x2a,0);keys_text(&k,0x1d,1);
    assert(keys_text(&k,0x263,1)==3);keys_resync(&k);
    assert(keys_text(&k,0x263,1)=='c');
    keys_text(&k,0x3a,1);keys_text(&k,0x3a,1);
    assert(keys_text(&k,0x261,1)=='A');keys_text(&k,0x3a,0);
    keys_text(&k,0x3a,1);assert(keys_text(&k,0x261,1)=='a');
    assert(keys_text(&k,0x1c,1)=='\n');
}
static void test_apps(void){
    App *a=malloc(sizeof *a);assert(a);app_init(a,APP_TERMINAL);
    Terminal *t=&a->data.terminal;
    for(int i=0;i<200;++i)terminal_append(t,"overflow\n",9);
    assert(t->count==TERM_LINES);
    char many[1000];memset(many,'a',sizeof many);terminal_append(t,many,sizeof many);
    for(unsigned i=0;i<t->count;++i)assert(strlen(t->lines[i])<=TERM_COLS);
    assert(terminal_run(t,"clear")==0);
    assert(terminal_run(t,"cd /")==0&&!strcmp(t->cwd,"/"));
    assert(terminal_run(t,"printf 'mirage-command-test\\n'")==0);
    for(int i=0;i<300&&app_busy(a);++i){terminal_tick(t);struct timespec delay={0,10000000};nanosleep(&delay,0);}
    assert(!app_busy(a));int found=0,exit_ok=0;
    for(unsigned i=0;i<t->count;++i){const char *l=t->lines[i];if(strstr(l,"mirage-command-test"))found=1;if(strstr(l,"[exit 0]"))exit_ok=1;}
    assert(found&&exit_ok);
    app_dispose(a);
    app_init(a,APP_FILES);assert(!strcmp(a->data.files.path,"/")&&a->data.files.count<=FILE_CAP);
    app_dispose(a);free(a);
}
int main(void){
    test_windows();test_canvas();test_keys();test_apps();
    puts("Mirage desktop host regression: PASS (window policy, clipping, US keys, command capture, file listing)");
    return 0;
}
