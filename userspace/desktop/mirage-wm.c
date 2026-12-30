#include "display.h"
#include "keys.h"
#include "apps.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <signal.h>
#include <unistd.h>
#include <sys/wait.h>
#include <errno.h>

typedef struct {
    Display d;
    Wm w;
    Keys keys;
    App *apps[WM_MAX];
    int running;
    const char *notice;
} Desktop;
static volatile sig_atomic_t stopping;
static void stop(int sig){(void)sig;stopping=1;}
static Rect full(const Desktop *s){return (Rect){0,0,s->w.width,s->w.height};}
static void notice(Desktop *s,const char *message){
    s->notice=message;wm_damage(&s->w,(Rect){0,WM_TOP,s->w.width,24});
}
static void draw_window(Canvas *c,const Desktop *s,int i){
    const Window *w=&s->w.windows[i];Rect r=w->box;
    if(w->minimized)return;
    int focused=s->w.focus==i;
    canvas_rect(c,(Rect){r.x+4,r.y+4,r.w,r.h},DARK);
    canvas_rect(c,r,PANEL);canvas_outline(c,r,focused?ACCENT:BORDER);
    canvas_rect(c,(Rect){r.x+1,r.y+1,r.w-2,WM_TITLE-1},focused?RGB(38,87,99):CARD);
    canvas_text(c,(Rect){r.x+10,r.y+10,r.w-108,8},wm_title(w->kind),TEXT,1);
    canvas_button(c,(Rect){r.x+r.w-90,r.y+2,29,24},"-",0);
    canvas_button(c,(Rect){r.x+r.w-60,r.y+2,29,24},w->maximized?"o":"+",0);
    canvas_button(c,(Rect){r.x+r.w-30,r.y+2,29,24},"x",0);
    if(s->apps[i])app_draw(c,wm_client(w),s->apps[i]);
    if(!w->maximized){
        for(int n=3;n<=11;n+=4)canvas_rect(c,(Rect){r.x+r.w-n,r.y+r.h-2,n-1,1},MUTED);
        for(int n=3;n<=11;n+=4)canvas_rect(c,(Rect){r.x+r.w-2,r.y+r.h-n,1,n-1},MUTED);
    }
}
static void paint(Canvas *c,void *ctx){
    Desktop *s=ctx;Wm *w=&s->w;
    canvas_rect(c,full(s),DESK_BG);
    canvas_rect(c,(Rect){0,WM_TOP,w->width,w->height/3},RGB(21,43,59));
    canvas_rect(c,(Rect){0,0,w->width,WM_TOP},DARK);
    canvas_text(c,(Rect){14,16,64,8},"MIRAGE",ACCENT,1);
    static const char *labels[]={"Terminal","Files","System","Doom","Exit"};
    for(int b=0;b<5;++b)canvas_button(c,wm_top_button(w,b),labels[b],0);
    for(int z=0;z<w->count;++z)draw_window(c,s,w->z[z]);
    canvas_rect(c,(Rect){0,w->height-WM_BOTTOM,w->width,WM_BOTTOM},DARK);
    for(int i=0;i<WM_MAX;++i){
        if(w->windows[i].used)canvas_button(c,wm_task(w,i),wm_title(w->windows[i].kind),w->focus==i);
    }
    if(s->notice){
        canvas_rect(c,(Rect){0,WM_TOP,w->width,24},PANEL);
        canvas_text(c,(Rect){10,WM_TOP+8,w->width-20,8},s->notice,ACCENT,1);
    }
    canvas_cursor(c,w->px,w->py);
}
static void destroy_app(Desktop *s,int i){
    app_dispose(s->apps[i]);free(s->apps[i]);s->apps[i]=0;wm_close(&s->w,i);
}
static int open_app(Desktop *s,enum AppKind kind){
    if(s->w.count>=WM_MAX){notice(s,"Six windows are open. Close one first.");return -1;}
    App *a=malloc(sizeof *a);
    if(!a){notice(s,"Not enough memory to open a window.");return -1;}
    int i=wm_create(&s->w,kind);
    if(i<0){free(a);return -1;}
    s->apps[i]=a;app_init(a,kind);return 0;
}
static void changed(Desktop *s,int i){
    if(!s->w.windows[i].minimized)wm_damage(&s->w,wm_client(&s->w.windows[i]));
}
static void close_app(Desktop *s,int i){
    App *a=s->apps[i];if(!a)return;
    if(app_busy(a)){app_cancel(a,1);notice(s,"Stopping command before closing window.");changed(s,i);}
    else destroy_app(s,i);
}
static int any_busy(const Desktop *s){
    for(int i=0;i<WM_MAX;++i)if(s->apps[i]&&app_busy(s->apps[i]))return 1;
    return 0;
}
/* Existing user-installed game and WAD only. Release the foreground raw
 * input/scanout lease before exec; reacquire only after the child exits. */
static int launch_doom(Desktop *s){
    const char *path="/usr/bin/doom",*wad="/usr/share/games/doom/game.wad";
    if(any_busy(s)){notice(s,"Finish or cancel running commands before launching Doom.");return 0;}
    if(access(path,X_OK)||access(wad,R_OK)){notice(s,"Doom or its installed WAD is missing.");return 0;}
    display_close(&s->d);
    pid_t pid=fork();int status=0,ok=0;
    if(pid==0){
        char *args[]={"doom","-iwad",(char *)wad,0};execv(path,args);_exit(127);
    }
    if(pid>0){
        pid_t r;
        do{r=waitpid(pid,&status,0);}while(r<0&&errno==EINTR);
        ok=r==pid&&WIFEXITED(status)&&WEXITSTATUS(status)==0;
    }
    if(stopping){s->running=0;return 1;}
    if(display_open(&s->d)||s->d.width!=s->w.width||s->d.height!=s->w.height){
        s->running=0;return -1;
    }
    wm_resync(&s->w);keys_resync(&s->keys);wm_damage(&s->w,full(s));
    notice(s,ok?0:"Doom exited with an error.");
    return 1;
}
static int handle(Desktop *s,Action a){
    if(a.type!=ACT_NONE&&s->notice)notice(s,0);
    switch(a.type){
    case ACT_TERMINAL:open_app(s,APP_TERMINAL);break;
    case ACT_FILES:open_app(s,APP_FILES);break;
    case ACT_SYSTEM:open_app(s,APP_SYSTEM);break;
    case ACT_EXIT:s->running=0;break;
    case ACT_DOOM:return launch_doom(s);
    case ACT_CLOSE:close_app(s,a.slot);break;
    case ACT_CLIENT:if(s->apps[a.slot]&&app_click(s->apps[a.slot],wm_client(&s->w.windows[a.slot]),a.x,a.y))changed(s,a.slot);break;
    default:break;
    }
    return 0;
}
static void tick(Desktop *s){
    uint64_t now=desktop_ticks();
    for(int i=0;i<WM_MAX;++i){
        App *a=s->apps[i];if(!a)continue;
        if(app_tick(a,now))changed(s,i);
        if(a->kind==APP_TERMINAL&&a->data.terminal.closing&&!app_busy(a))destroy_app(s,i);
    }
}
static void cleanup(Desktop *s){
    display_close(&s->d);
    for(int i=0;i<WM_MAX;++i)if(s->apps[i]&&app_busy(s->apps[i]))app_cancel(s->apps[i],1);
    /* A bounded reap interval avoids an unresponsive exit on a stuck I/O. */
    for(int n=0;n<100&&any_busy(s);++n){tick(s);desktop_sleep(5);}
    for(int i=0;i<WM_MAX;++i)if(s->apps[i])destroy_app(s,i);
}
int main(int argc,char **argv){
    int smoke=argc==2&&!strcmp(argv[1],"--smoke");
    int session=argc==2&&!strcmp(argv[1],"--session");
    if(argc==2&&!strcmp(argv[1],"--help")){
        puts("Usage: mirage-wm [--smoke]\nCtrl+Esc exits, Alt+Tab switches windows.");return 0;
    }
    if(argc!=1&&!smoke&&!session){fprintf(stderr,"Usage: mirage-wm [--smoke]\n");return 2;}
    if(geteuid()!=0){fprintf(stderr,"mirage-wm: native graphics currently requires root\n");return 1;}
    signal(SIGINT,stop);signal(SIGTERM,stop);
    Desktop s={0};s.running=1;
    if(display_open(&s.d)){fprintf(stderr,"mirage-wm: cannot acquire native display/input\n");return 1;}
    wm_init(&s.w,s.d.width,s.d.height);
    int err=open_app(&s,APP_TERMINAL)<0;
    if(smoke&&!err)err=open_app(&s,APP_FILES)<0||open_app(&s,APP_SYSTEM)<0;
    while(!err&&s.running&&!stopping){
        tick(&s);
        if(display_paint(&s.d,wm_take_damage(&s.w),paint,&s)){err=1;break;}
        if(smoke){
            struct mirage_key_event events[64];
            if(display_input(events,64)<0)err=1;
            desktop_sleep(350);break;
        }
        struct mirage_key_event events[64];int n=display_input(events,64);
        if(n<0){err=1;break;}
        for(int i=0;i<n&&s.running;++i){
            struct mirage_key_event *e=&events[i];
            if(e->type==MIRAGE_INPUT_RESYNC){keys_resync(&s.keys);wm_resync(&s.w);}
            else if(e->type==MIRAGE_INPUT_MOUSE){
                int result=handle(&s,wm_pointer(&s.w,mirage_mouse_dx(e),mirage_mouse_dy(e),e->code));
                if(result<0)err=1;
                if(result)break; /* Discard pre-handoff input after Doom. */
            }else if(e->type==MIRAGE_INPUT_KEY){
                int ch=keys_text(&s.keys,e->code,e->value!=0),focus=s.w.focus;
                if(ch==27&&s.keys.ctrl)s.running=0;
                else if(ch=='\t'&&s.keys.alt)wm_cycle(&s.w);
                else if(ch&&focus>=0&&s.apps[focus]&&app_key(s.apps[focus],ch))changed(&s,focus);
            }
        }
        desktop_sleep(10);
    }
    cleanup(&s);
    if(err){fprintf(stderr,"mirage-wm: session failed (display/input or allocation)\n");return 1;}
    if(smoke&&!stopping)puts("mirage-wm: PASS (native display/input lease and composition; physical input test still required)");
    if(session&&!stopping){
        /* Replace, rather than detach, the session process. The original
         * Bash foreground job remains responsible for its lifetime. */
        char *args[]={"mirage-dm",0};execv("/usr/bin/mirage-dm",args);
        perror("mirage-wm: cannot return to greeter");return 1;
    }
    return 0;
}
