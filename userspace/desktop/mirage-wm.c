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
#include <mirage/syscall.h>

typedef struct {
    Display d;
    Wm w;
    Keys keys;
    App *apps[WM_MAX];
    int running,menu,restart;
    unsigned theme;
    const char *notice;
} Desktop;
static volatile sig_atomic_t stopping;
static void stop(int sig){(void)sig;stopping=1;}
static Rect full(const Desktop *s){return (Rect){0,0,s->w.width,s->w.height};}
static Rect toast(const Desktop *s){int width=s->w.width<550?s->w.width-24:526;return (Rect){s->w.width-width-12,WM_TOP+10,width,34};}
static Rect menu_box(const Desktop *s){
    if(s->menu==1)return (Rect){12,WM_TOP+6,350,286};
    int height=s->menu==2?290:244;
    return (Rect){(s->w.width-350)/2,(s->w.height-height)/2,350,height};
}
static Rect launcher_item(Rect r,int n){return (Rect){r.x+12+(n%2)*163,r.y+48+(n/2)*73,158,66};}
static Rect power_item(Rect r,int n){return (Rect){r.x+18,r.y+48+n*46,r.w-36,38};}
static Rect confirm_item(Rect r,int yes){return (Rect){r.x+18+yes*160,r.y+r.h-60,154,38};}
static void notice(Desktop *s,const char *message){
    s->notice=message;Rect r=toast(s);wm_damage(&s->w,(Rect){r.x-14,r.y-14,r.w+28,r.h+34});
}
static enum Icon app_icon(enum AppKind kind){return kind==APP_TERMINAL?ICON_TERMINAL:kind==APP_FILES?ICON_FOLDER:kind==APP_SYSTEM?ICON_SYSTEM:ICON_WAYLAND;}
static void chrome_icon(Canvas *c,Rect r,const char *label,enum Icon icon,int selected){
    canvas_round(c,r,10,selected?RGB(64,91,104):CARD,selected?250:165);
    int size=r.h-12;if(size>26)size=26;
    if(r.w<canvas_text_width(label,1)+size+20)size=20;
    canvas_icon(c,(Rect){r.x+7,r.y+(r.h-size)/2,size,size},icon);
    int left=r.x+size+12;
    canvas_text(c,(Rect){left,r.y+(r.h-18)/2,r.x+r.w-left-4,19},label,selected?ACCENT:TEXT,1);
}
static void draw_window(Canvas *c,const Desktop *s,int i){
    const Window *w=&s->w.windows[i];Rect r=w->box;
    if(w->minimized)return;
    int focused=s->w.focus==i,rad=w->maximized?0:14;
    if(!w->maximized)canvas_shadow(c,r,rad);
    canvas_round(c,r,rad,focused?RGB(88,136,144):BORDER,240);
    canvas_round(c,(Rect){r.x+1,r.y+1,r.w-2,r.h-2},rad?rad-1:0,PANEL,248);
    canvas_icon(c,(Rect){r.x+12,r.y+9,24,24},app_icon(w->kind));
    canvas_text(c,(Rect){r.x+45,r.y+12,r.w-145,21},wm_title(w->kind),focused?TEXT:MUTED,1);
    for(int n=0;n<3;++n){
        Rect b={r.x+r.w-88+n*30,r.y+9,24,24};
        canvas_round(c,b,7,n==2?RGB(143,69,84):CARD,230);
        if(n==0)canvas_rect(c,(Rect){b.x+7,b.y+15,10,1},TEXT);
        else if(n==1){canvas_outline(c,(Rect){b.x+7,b.y+7,10,10},TEXT);}
        else for(int j=0;j<9;++j){canvas_rect(c,(Rect){b.x+7+j,b.y+7+j,1,1},TEXT);canvas_rect(c,(Rect){b.x+15-j,b.y+7+j,1,1},TEXT);}
    }
    if(s->apps[i]){
        Rect client=wm_client(w);
        app_draw(c,client,s->apps[i]);
    }
    if(!w->maximized){
        for(int n=4;n<=12;n+=4)canvas_alpha(c,(Rect){r.x+r.w-n,r.y+r.h-4,n-2,1},MUTED,160);
    }
}
static void paint_menu(Canvas *c,const Desktop *s){
    Rect r=menu_box(s);
    if(s->menu!=1)canvas_alpha(c,full(s),RGB(4,8,18),120);
    canvas_shadow(c,r,16);canvas_round(c,r,16,BORDER,230);
    canvas_round(c,(Rect){r.x+1,r.y+1,r.w-2,r.h-2},15,PANEL,249);
    if(s->menu==1){
        canvas_text(c,(Rect){r.x+16,r.y+12,r.w-32,30},"Applications",TEXT,2);
        static const char *names[]={"Terminal","Files","System","Doom","Wayland","Wallpaper"};
        static const enum Icon icons[]={ICON_TERMINAL,ICON_FOLDER,ICON_SYSTEM,ICON_DOOM,ICON_WAYLAND,ICON_WALLPAPER};
        for(int n=0;n<6;++n){
            Rect b=launcher_item(r,n);
            canvas_round(c,b,10,CARD,230);
            canvas_icon(c,(Rect){b.x+10,b.y+17,32,32},icons[n]);
            canvas_text(c,(Rect){b.x+50,b.y+23,b.w-54,22},names[n],TEXT,1);
        }
    }else if(s->menu==2){
        canvas_text(c,(Rect){r.x+18,r.y+12,r.w-36,30},"Session",TEXT,2);
        canvas_button(c,power_item(r,0),"Log out",0);
        canvas_button(c,power_item(r,1),"Soft reboot",0);
        canvas_button(c,power_item(r,2),"Hardware restart",0);
        canvas_button(c,power_item(r,3),"Shut down",0);
        canvas_button(c,power_item(r,4),"Cancel",0);
    }else {
        const char *title=s->menu==3?"Log out?":s->menu==4?"Soft reboot?":s->menu==5?"Hardware restart?":"Shut down?";
        canvas_text(c,(Rect){r.x+18,r.y+14,r.w-36,32},title,TEXT,2);
        const char *body=s->menu==3?"This closes the desktop and its tracked commands.":s->menu==4?"This performs a same-image runtime restart. All running processes will terminate. QFS is synchronized by the kernel.":"Experimental ACPI power. All processes terminate and QFS is synchronized. Save your work; failed firmware transition halts.";
        canvas_text(c,(Rect){r.x+18,r.y+61,r.w-36,103},body,MUTED,1);
        canvas_button(c,confirm_item(r,0),"Cancel",0);
        canvas_button(c,confirm_item(r,1),s->menu==3?"Log out":s->menu==6?"Shut down":"Restart",1);
    }
}
static void paint(Canvas *c,void *ctx){
    Desktop *s=ctx;Wm *w=&s->w;
    canvas_wallpaper(c,w->width,w->height,s->theme);
    for(int z=0;z<w->count;++z)draw_window(c,s,w->z[z]);
    canvas_alpha(c,(Rect){0,0,w->width,WM_TOP},DARK,223);
    canvas_icon(c,(Rect){12,11,30,30},ICON_APPS);
    canvas_text(c,(Rect){49,17,53,22},"Aurora",TEXT,1);
    static const char *labels[]={"Terminal","Files","System","Doom","Power"};
    static const enum Icon icons[]={ICON_TERMINAL,ICON_FOLDER,ICON_SYSTEM,ICON_DOOM,ICON_POWER};
    for(int b=0;b<5;++b)chrome_icon(c,wm_top_button(w,b),labels[b],icons[b],0);
    canvas_alpha(c,(Rect){0,w->height-WM_BOTTOM,w->width,WM_BOTTOM},DARK,218);
    for(int i=0;i<WM_MAX;++i)if(w->windows[i].used)
        chrome_icon(c,wm_task(w,i),wm_title(w->windows[i].kind),app_icon(w->windows[i].kind),w->focus==i);
    if(s->notice){
        Rect r=toast(s);canvas_shadow(c,r,9);canvas_round(c,r,9,PANEL,250);
        canvas_text(c,(Rect){r.x+12,r.y+7,r.w-24,21},s->notice,ACCENT,1);
    }
    if(s->menu)paint_menu(c,s);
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
    s->apps[i]=a;app_init(a,kind);
    if(kind==APP_WAYLAND&&a->data.wayland)wl_output_size(&a->data.wayland->core,(unsigned)s->w.width,(unsigned)s->w.height);
    return 0;
}
static void changed(Desktop *s,int i){
    if(!s->w.windows[i].minimized)wm_damage(&s->w,wm_client(&s->w.windows[i]));
}
static void close_app(Desktop *s,int i){
    App *a=s->apps[i];if(!a)return;
    if(app_busy(a)){
        if(a->kind==APP_WAYLAND&&a->data.wayland){peer_request_close(a->data.wayland);notice(s,"Closing client window.");}
        else{app_cancel(a,1);notice(s,"Stopping active work before closing window.");}
        changed(s,i);
    }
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
    if(any_busy(s)){notice(s,"Finish or cancel active work before launching Doom.");return 0;}
    if(access(path,X_OK)||access(wad,R_OK)){notice(s,"Doom or its installed WAD is missing.");return 0;}
    display_close(&s->d);
    pid_t pid=fork();int status=0,ok=0;
    if(pid==0){
        signal(SIGPIPE,SIG_DFL);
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
    case ACT_EXIT:s->menu=2;wm_damage(&s->w,full(s));break;
    case ACT_LAUNCHER:s->menu=1;wm_damage(&s->w,full(s));break;
    case ACT_DOOM:return launch_doom(s);
    case ACT_CLOSE:close_app(s,a.slot);break;
    case ACT_CLIENT:if(s->apps[a.slot]&&app_click(s->apps[a.slot],wm_client(&s->w.windows[a.slot]),a.x,a.y))changed(s,a.slot);break;
    default:break;
    }
    return 0;
}
static int menu_click(Desktop *s){
    Rect r=menu_box(s);int x=s->w.px,y=s->w.py,menu=s->menu;
    s->menu=0;wm_damage(&s->w,full(s));
    if(menu==1){
        for(int i=0;i<6;++i)if(rect_has(launcher_item(r,i),x,y)){
            if(i==0)open_app(s,APP_TERMINAL);
            else if(i==1)open_app(s,APP_FILES);
            else if(i==2)open_app(s,APP_SYSTEM);
            else if(i==3)return launch_doom(s);
            else if(i==4)open_app(s,APP_WAYLAND);
            else s->theme=(s->theme+1)%3;
            break;
        }
    }else if(menu==2){
        for(int i=0;i<4;++i)if(rect_has(power_item(r,i),x,y)){s->menu=3+i;break;}
    }else if(menu>=3&&menu<=6){
        if(rect_has(confirm_item(r,1),x,y)){
            if(menu>=4&&access("/usr/bin/kernel-restart",X_OK))notice(s,"Kernel restart utility unavailable.");
            else if(menu>=5&&mirage_error_to_errno(mirage_syscall6(MIRAGE_SYS_KERNEL_RESTART,0x4d49524147455253UL,(unsigned long)(menu-4),1,0,0,0)))
                notice(s,"ACPI hardware power transition unavailable on this firmware.");
            else {s->restart=menu-3;s->running=0;}
        }
    }
    return 0;
}
static void tick(Desktop *s){
    uint64_t now=desktop_ticks();
    for(int i=0;i<WM_MAX;++i){
        App *a=s->apps[i];if(!a)continue;
        if(app_tick(a,now))changed(s,i);
        if(a->kind==APP_WAYLAND&&a->data.wayland){
            WlCore *w=&a->data.wayland->core;Window *win=&s->w.windows[i];
            if(w->state_dirty){
                w->state_dirty=0;
                if(w->want_state==16)wm_minimize(&s->w,i);
                else if(w->want_state!=2&&win->maximized!=(w->want_state==1))wm_maximize(&s->w,i);
                /* Fullscreen is denied by this desktop policy, rather than
                   misreporting a maximized window as fullscreen. */
                if(w->toplevel&&w->configured){
                    unsigned state=(win->maximized?1u:0u)|(s->w.focus==i&&!win->minimized?8u:0u);
                    Rect r=wm_client(win);(void)wl_toplevel_configure(w,(unsigned)r.w,(unsigned)r.h,state);
                }
            }
        }
        if(app_closing(a)&&!app_busy(a))destroy_app(s,i);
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
    int wl_smoke=argc==2&&!strcmp(argv[1],"--wayland-smoke");
    int session=argc==2&&!strcmp(argv[1],"--session");
    if(argc==2&&!strcmp(argv[1],"--help")){
        puts("Usage: mirage-wm [--smoke|--wayland-smoke]\nCtrl+Esc exits, Alt+Tab switches windows.");return 0;
    }
    if(argc!=1&&!smoke&&!session&&!wl_smoke){fprintf(stderr,"Usage: mirage-wm [--smoke|--wayland-smoke]\n");return 2;}
    if(geteuid()!=0){fprintf(stderr,"mirage-wm: native graphics currently requires root\n");return 1;}
    signal(SIGINT,stop);signal(SIGTERM,stop);signal(SIGPIPE,SIG_IGN);
    Desktop s={0};s.running=1;
    if(display_open(&s.d)){fprintf(stderr,"mirage-wm: cannot acquire native display/input\n");return 1;}
    wm_init(&s.w,s.d.width,s.d.height);
    int buffered=s.d.front!=0;
    int err=open_app(&s,wl_smoke?APP_WAYLAND:APP_TERMINAL)<0;
    unsigned smoke_loops=0;
    if(smoke&&!err)err=open_app(&s,APP_FILES)<0||open_app(&s,APP_SYSTEM)<0;
    while(!err&&s.running&&!stopping){
        tick(&s);
        Rect damage=wm_take_damage(&s.w);
        if(display_paint(&s.d,damage,paint,&s)){err=1;break;}
        if(damage.w&&damage.h&&!s.menu)for(int i=0;i<WM_MAX;++i)
            if(s.apps[i]&&!s.w.windows[i].minimized)app_presented(s.apps[i],(uint32_t)desktop_ticks());
        if(wl_smoke){
            WlPeer *p=s.apps[0]?s.apps[0]->data.wayland:0;
            if(!p||p->failed||++smoke_loops>1000){err=1;break;}
            if(p->finished){
                if(!p->core.fw||!p->core.fh||p->core.failed||p->core.ready_callbacks){err=1;break;}
                desktop_sleep(350);break;
            }
            desktop_sleep(10);continue;
        }
        if(smoke){
            struct mirage_key_event events[64];
            if(display_input(events,64)<0)err=1;
            desktop_sleep(350);break;
        }
        struct mirage_key_event events[64];int n=display_input(events,64);
        if(n<0){err=1;break;}
        for(int i=0;i<n&&s.running;++i){
            struct mirage_key_event *e=&events[i];
            if(e->type==MIRAGE_INPUT_RESYNC){
                keys_resync(&s.keys);wm_resync(&s.w);
                for(int j=0;j<WM_MAX;++j)if(s.apps[j])app_pointer(s.apps[j],wm_client(&s.w.windows[j]),0,s.w.px,s.w.py,0,(uint32_t)desktop_ticks());
            }
            else if(e->type==MIRAGE_INPUT_MOUSE){
                int result=0;
                if(s.menu){
                    if(wm_pointer_modal(&s.w,mirage_mouse_dx(e),mirage_mouse_dy(e),e->code))result=menu_click(&s);
                }else result=handle(&s,wm_pointer(&s.w,mirage_mouse_dx(e),mirage_mouse_dy(e),e->code));
                if(result<0)err=1;
                if(!result)for(int j=0;j<WM_MAX;++j)if(s.apps[j]){
                    int allowed=!s.menu&&s.w.focus==j&&!s.w.windows[j].minimized&&s.w.capture<0&&!s.w.suppress;
                    app_pointer(s.apps[j],wm_client(&s.w.windows[j]),allowed,s.w.px,s.w.py,s.w.buttons,(uint32_t)desktop_ticks());
                }
                if(result)break; /* Discard pre-handoff input after Doom. */
            }else if(e->type==MIRAGE_INPUT_KEY){
                int ch=keys_text(&s.keys,e->code,e->value!=0),focus=s.w.focus;
                if(ch==27&&s.keys.ctrl)s.running=0;
                else if(s.menu){if(ch==27){s.menu=0;wm_damage(&s.w,full(&s));}}
                else if(ch=='\t'&&s.keys.alt)wm_cycle(&s.w);
                else if(ch&&focus>=0&&s.apps[focus]&&app_key(s.apps[focus],ch))changed(&s,focus);
            }
        }
        desktop_sleep(10);
    }
    cleanup(&s);
    if(err){fprintf(stderr,"mirage-wm: session failed (display/input or allocation)\n");return 1;}
    if(wl_smoke&&!stopping)puts("mirage-wm: PASS (separate Wayland wire client, buffer commit, scanout frame callback)");
    if(smoke&&!stopping)printf("mirage-wm: PASS (native display/input lease, %s; physical input test still required)\n",buffered?"software double-buffer composition":"bounded strip fallback");
    if(s.restart&&!stopping){
        char *args[]={"kernel-restart","--yes",0,0};
        if(s.restart>=2){args[1]=s.restart==2?"--hardware":"--shutdown";args[2]="--yes";}
        execv("/usr/bin/kernel-restart",args);
        perror("mirage-wm: power operation unavailable");return 1;
    }
    if(session&&!stopping){
        /* Replace, rather than detach, the session process. The original
         * Bash foreground job remains responsible for its lifetime. */
        char *args[]={"mirage-dm",0};execv("/usr/bin/mirage-dm",args);
        perror("mirage-wm: cannot return to greeter");return 1;
    }
    return 0;
}
