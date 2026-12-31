#include "display.h"
#include "keys.h"
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
#include <string.h>
#include <signal.h>

static volatile sig_atomic_t stopping;
static void stop(int sig){(void)sig;stopping=1;}
static int confirm;
static Rect card(const Wm *w){return (Rect){(w->width-386)/2,(w->height-286)/2,386,286};}
static Rect start_button(const Wm *w){Rect r=card(w);return (Rect){r.x+28,r.y+128,r.w-56,40};}
static Rect exit_button(const Wm *w){Rect r=card(w);return (Rect){r.x+28,r.y+180,r.w-56,36};}
static Rect reboot_button(const Wm *w){Rect r=card(w);return (Rect){r.x+28,r.y+228,r.w-56,36};}
static void paint(Canvas *c,void *ctx){
    Wm *w=ctx;Rect r=card(w);
    canvas_wallpaper(c,w->width,w->height,0);
    canvas_shadow(c,r,20);canvas_round(c,r,20,BORDER,220);
    canvas_round(c,(Rect){r.x+1,r.y+1,r.w-2,r.h-2},19,PANEL,244);
    canvas_icon(c,(Rect){r.x+28,r.y+26,46,46},ICON_APPS);
    canvas_text(c,(Rect){r.x+88,r.y+20,r.w-112,48},confirm?"Restart?":"Aurora",TEXT,3);
    if(confirm){
        canvas_text(c,(Rect){r.x+28,r.y+83,r.w-56,44},"All running processes will terminate. QFS is synchronized.",MUTED,1);
        canvas_button(c,start_button(w),"Confirm soft reboot",1);
        canvas_button(c,exit_button(w),"Cancel",0);
    }else{
        canvas_text(c,(Rect){r.x+28,r.y+83,r.w-56,22},"GNU/Mirage  |  Root console session",MUTED,1);
        canvas_button(c,start_button(w),"Start desktop",1);
        canvas_button(c,exit_button(w),"Return to console",0);
        canvas_button(c,reboot_button(w),"Soft reboot",0);
    }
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
                if(ch=='\n')choice=confirm?3:1;
                else if(ch==27){if(confirm){confirm=0;wm_damage(&w,(Rect){0,0,w.width,w.height});}else choice=2;}
            }else if(e->type==MIRAGE_INPUT_MOUSE){
                unsigned prev=w.buttons;int suppressed=w.suppress;
                (void)wm_pointer(&w,mirage_mouse_dx(e),mirage_mouse_dy(e),e->code);
                if(!suppressed&&!(prev&1)&&(w.buttons&1)){
                    if(rect_has(start_button(&w),w.px,w.py))choice=confirm?3:1;
                    else if(rect_has(exit_button(&w),w.px,w.py)){
                        if(confirm){confirm=0;wm_damage(&w,(Rect){0,0,w.width,w.height});}else choice=2;
                    }else if(!confirm&&rect_has(reboot_button(&w),w.px,w.py)){confirm=1;wm_damage(&w,(Rect){0,0,w.width,w.height});}
                }
            }
        }
        desktop_sleep(10);
    }
    display_close(&d);
    if(err){fprintf(stderr,"mirage-dm: display or input failed\n");return 1;}
    if(choice==1&&!stopping)return launch(1);
    if(choice==3&&!stopping){char *args[]={"kernel-restart","--yes",0};execv("/usr/bin/kernel-restart",args);perror("mirage-dm: restart unavailable");return 1;}
    return 0;
}
