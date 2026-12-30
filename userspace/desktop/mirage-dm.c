#include "display.h"
#include "keys.h"
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
#include <string.h>
#include <signal.h>

static volatile sig_atomic_t stopping;
static void stop(int sig){(void)sig;stopping=1;}
static Rect card(const Wm *w){return (Rect){(w->width-360)/2,(w->height-226)/2,360,226};}
static Rect start_button(const Wm *w){Rect r=card(w);return (Rect){r.x+24,r.y+116,r.w-48,36};}
static Rect exit_button(const Wm *w){Rect r=card(w);return (Rect){r.x+24,r.y+164,r.w-48,36};}
static void paint(Canvas *c,void *ctx){
    Wm *w=ctx;Rect r=card(w);
    canvas_rect(c,(Rect){0,0,w->width,w->height},DESK_BG);
    canvas_rect(c,(Rect){0,0,w->width,w->height/3},RGB(21,43,59));
    canvas_rect(c,(Rect){r.x+5,r.y+5,r.w,r.h},DARK);
    canvas_rect(c,r,PANEL);canvas_outline(c,r,BORDER);
    canvas_rect(c,(Rect){r.x,r.y,r.w,3},ACCENT);
    canvas_text(c,(Rect){r.x+24,r.y+24,r.w-48,24},"MIRAGE",ACCENT,3);
    canvas_text(c,(Rect){r.x+24,r.y+64,r.w-48,30},"Desktop session\nCurrent console user: root",TEXT,1);
    canvas_button(c,start_button(w),"Start desktop",1);
    canvas_button(c,exit_button(w),"Return to console",0);
    canvas_cursor(c,w->px,w->py);
}
static int launch(int greeter){
    char *argv[]={"mirage-wm",greeter?"--session":0,0};
    execv("/usr/bin/mirage-wm",argv);
    perror("mirage-dm: cannot start mirage-wm");return 1;
}
int main(int argc,char **argv){
    if(argc==2&&!strcmp(argv[1],"--help")){
        puts("Usage: mirage-dm [--start]\nSelect a native desktop session from the existing root console.");return 0;
    }
    if(argc>2||(argc==2&&strcmp(argv[1],"--start"))){fprintf(stderr,"Usage: mirage-dm [--start]\n");return 2;}
    if(geteuid()!=0){fprintf(stderr,"mirage-dm: native graphics currently requires root\n");return 1;}
    if(argc==2)return launch(0);
    signal(SIGINT,stop);signal(SIGTERM,stop);
    Display d;if(display_open(&d)){fprintf(stderr,"mirage-dm: cannot acquire native display/input\n");return 1;}
    Wm w;wm_init(&w,d.width,d.height);Keys keys={0};int choice=0,err=0;
    while(!stopping&&!choice){
        Rect damage=wm_take_damage(&w);
        if(display_paint(&d,damage,paint,&w)){err=1;break;}
        struct mirage_key_event events[64];int n=display_input(events,64);
        if(n<0){err=1;break;}
        for(int i=0;i<n&&!choice;++i){
            struct mirage_key_event *e=&events[i];
            if(e->type==MIRAGE_INPUT_RESYNC){wm_resync(&w);keys_resync(&keys);}
            else if(e->type==MIRAGE_INPUT_KEY){
                int ch=keys_text(&keys,e->code,e->value!=0);
                if(ch=='\n')choice=1;else if(ch==27)choice=2;
            }else if(e->type==MIRAGE_INPUT_MOUSE){
                unsigned prev=w.buttons;int suppressed=w.suppress;
                (void)wm_pointer(&w,mirage_mouse_dx(e),mirage_mouse_dy(e),e->code);
                if(!suppressed&&!(prev&1)&&(w.buttons&1)){
                    if(rect_has(start_button(&w),w.px,w.py))choice=1;
                    if(rect_has(exit_button(&w),w.px,w.py))choice=2;
                }
            }
        }
        desktop_sleep(10);
    }
    display_close(&d);
    if(err){fprintf(stderr,"mirage-dm: display or input failed\n");return 1;}
    if(choice==1&&!stopping)return launch(1);
    return 0;
}
