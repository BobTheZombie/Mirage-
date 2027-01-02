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
#include <time.h>
#include <fcntl.h>
#include <mirage/syscall.h>
#include <mirage/graphics.h>

typedef struct {
    Display d;
    Wm w;
    Keys keys;
    App *apps[WM_MAX];
    int running,menu,restart,fullscreen,game_capture,doom_smoke;
    int context_slot,context_kind,context_x,context_y;
    int gpu_active;
    pid_t gpu_child;
    const char *notice;
    char clock[40],search[24];
    uint64_t clock_checked;
} Desktop;
static volatile sig_atomic_t stopping;
static void stop(int sig){(void)sig;stopping=1;}
static Rect full(const Desktop *s){return (Rect){0,0,s->w.width,s->w.height};}
static Rect toast(const Desktop *s){int width=s->w.width<550?s->w.width-24:526;return (Rect){s->w.width-width-12,WM_TOP+10,width,34};}
/* Three context types: workspace, task/window, and file browser. */
static const char *const desk_context[]={"Open Terminal","Open Files","Desktop settings","Next wallpaper","System monitor"};
static const char *const win_context[]={"Focus / Restore","Minimize","Maximize / Restore","Close window"};
static const char *const file_context[]={"Open / Preview","New folder","Rename","Copy","Paste","Delete...","Refresh","Item information","Toggle hidden files","Cut / Move"};
static int context_count(const Desktop *s){return s->context_kind==2?10:s->context_kind==1?4:5;}
static const char *context_label(const Desktop *s,int n){return s->context_kind==2?file_context[n]:s->context_kind==1?win_context[n]:desk_context[n];}
static Rect context_item(Rect r,int n){return (Rect){r.x+7,r.y+7+n*30,r.w-14,28};}
static Rect menu_box(const Desktop *s){
    if(s->menu==8){
        int width=s->w.width<242?s->w.width:242,h=14+context_count(s)*30;
        int x=s->context_x,y=s->context_y;
        if(x+width>s->w.width)x=s->w.width-width;
        if(y+h>s->w.height)y=s->w.height-h;
        if(y<0)y=0;
        return (Rect){x,y,width,h};
    }
    if(s->menu==1)return (Rect){12,WM_TOP+6,350,342};
    if(s->menu==7)return (Rect){(s->w.width-350)/2,(s->w.height-190)/2,350,190};
    int height=s->menu==2?290:244;
    return (Rect){(s->w.width-350)/2,(s->w.height-height)/2,350,height};
}
static Rect launcher_item(Rect r,int n){return (Rect){r.x+12+(n%2)*163,r.y+83+(n/2)*62,158,58};}
static const char *const launcher_names[]={"Terminal","Files","System","Doom","Wayland","Wallpaper","Network","Settings"};
static const enum Icon launcher_icons[]={ICON_TERMINAL,ICON_FOLDER,ICON_SYSTEM,ICON_DOOM,ICON_WAYLAND,ICON_WALLPAPER,ICON_NETWORK,ICON_SETTINGS};
enum { LAUNCHER_COUNT=sizeof launcher_names/sizeof launcher_names[0] };
static int launcher_match(const Desktop *s,int index){return wm_launcher_match(launcher_names[index],s->search);}
static void launcher_open(Desktop *s){s->search[0]=0;s->menu=1;wm_damage(&s->w,full(s));}
static Rect power_item(Rect r,int n){return (Rect){r.x+18,r.y+48+n*46,r.w-36,38};}
static Rect confirm_item(Rect r,int yes){return (Rect){r.x+18+yes*160,r.y+r.h-60,154,38};}
static void notice(Desktop *s,const char *message){
    s->notice=message;Rect r=toast(s);wm_damage(&s->w,(Rect){r.x-14,r.y-14,r.w+28,r.h+34});
}
static enum Icon app_icon(enum AppKind kind){return kind==APP_TERMINAL?ICON_TERMINAL:kind==APP_FILES?ICON_FOLDER:kind==APP_SYSTEM?ICON_SYSTEM:kind==APP_DOOM?ICON_DOOM:kind==APP_NETWORK?ICON_NETWORK:kind==APP_SETTINGS?ICON_SETTINGS:ICON_WAYLAND;}
static void dock_tile(Canvas *c,Rect r,enum Icon icon,int hover,int running,int focused){
    if(hover||focused)canvas_round(c,r,10,RGB(100,140,164),hover?110:75);
    canvas_icon(c,(Rect){r.x+4,r.y+1,38,38},icon);
    if(running)canvas_round(c,(Rect){r.x+19,r.y+43,8,4},2,focused?ACCENT:MUTED,255);
}
static void draw_dock(Canvas *c,const Desktop *s){
    const Wm *w=&s->w;Rect r=wm_dock(w);
    canvas_shadow(c,r,20);canvas_glass(c,r,20,RGB(21,31,52),174);
    static const enum Icon icons[]={ICON_TERMINAL,ICON_FOLDER,ICON_SYSTEM,ICON_WAYLAND,ICON_DOOM};
    static const char *labels[]={"Terminal","Files","System","Wayland","Doom"};
    const char *hint=0;Rect anchor={0};
    for(int i=0;i<WM_PINNED;++i){
        Rect b=wm_pin(w,i);int hover=rect_has(b,w->px,w->py);
        dock_tile(c,b,icons[i],hover,0,0);
        if(hover){hint=labels[i];anchor=b;}
    }
    if(w->count)canvas_alpha(c,(Rect){r.x+258,r.y+11,1,r.h-22},MUTED,125);
    for(int i=0;i<WM_MAX;++i)if(w->windows[i].used){
        Rect b=wm_task(w,i);int hover=rect_has(b,w->px,w->py);
        dock_tile(c,b,app_icon(w->windows[i].kind),hover,1,w->focus==i);
        if(w->windows[i].minimized)canvas_round(c,(Rect){b.x+4,b.y+1,38,38},7,DARK,100);
        if(hover){hint=wm_title(w->windows[i].kind);anchor=b;}
    }
    if(hint&&!s->menu){
        int width=canvas_text_width(hint,1)+22;
        Rect b={anchor.x+(anchor.w-width)/2,r.y-30,width,25};
        canvas_round(c,b,7,DARK,250);
        canvas_text(c,(Rect){b.x+11,b.y+3,width-18,20},hint,TEXT,1);
    }
}
static void draw_window(Canvas *c,const Desktop *s,int i){
    const Window *w=&s->w.windows[i];Rect r=w->box;
    if(w->minimized)return;
    int focused=s->w.focus==i,rad=w->maximized?0:17;
    if(!w->maximized)canvas_shadow(c,r,rad);
    canvas_glass(c,r,rad,focused?RGB(31,42,69):RGB(24,32,54),focused?176:210);
    canvas_icon(c,(Rect){r.x+12,r.y+9,24,24},app_icon(w->kind));
    canvas_text(c,(Rect){r.x+45,r.y+12,r.w-145,21},wm_title(w->kind),focused?TEXT:MUTED,1);
    for(int n=0;n<3;++n){
        Rect b={r.x+r.w-88+n*30,r.y+9,24,24};
        canvas_round(c,b,8,n==2?RGB(167,77,103):RGB(128,150,185),n==2?82:54);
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
    if(s->menu!=1&&s->menu!=8)canvas_alpha(c,full(s),RGB(4,8,18),120);
    canvas_shadow(c,r,17);canvas_glass(c,r,17,RGB(24,34,56),s->menu==8?240:218);
    if(s->menu==8){
        for(int n=0;n<context_count(s);++n){
            Rect b=context_item(r,n);int hover=rect_has(b,s->w.px,s->w.py);if(hover)canvas_round(c,b,7,ACCENT,65);
            canvas_text(c,(Rect){b.x+10,b.y+5,b.w-20,20},context_label(s,n),TEXT,1);
        }
    }else if(s->menu==1){
        canvas_text(c,(Rect){r.x+16,r.y+12,r.w-32,30},"Applications",TEXT,2);
        Rect search={r.x+12,r.y+46,r.w-24,31};
        canvas_round(c,search,8,DARK,230);
        canvas_text(c,(Rect){search.x+10,search.y+6,search.w-20,21},s->search[0]?s->search:"Type to find an app",s->search[0]?TEXT:MUTED,1);
        int visible=0;
        for(int n=0;n<LAUNCHER_COUNT;++n)if(launcher_match(s,n)){
            Rect b=launcher_item(r,visible++);
            canvas_round(c,b,10,rect_has(b,s->w.px,s->w.py)?RGB(70,104,127):CARD,230);
            canvas_icon(c,(Rect){b.x+10,b.y+13,32,32},launcher_icons[n]);
            canvas_text(c,(Rect){b.x+50,b.y+19,b.w-54,22},launcher_names[n],TEXT,1);
        }
        if(!visible)canvas_text(c,(Rect){r.x+20,r.y+98,r.w-40,24},"No matching applications",MUTED,1);
    }else if(s->menu==7){
        canvas_text(c,(Rect){r.x+18,r.y+12,r.w-36,30},"Play Doom",TEXT,2);
        canvas_button(c,power_item(r,0),"Windowed",0);
        canvas_button(c,power_item(r,1),"Fullscreen",0);
        canvas_text(c,(Rect){r.x+18,r.y+144,r.w-36,40},"F11 toggles fullscreen; F12 releases mouse.",MUTED,1);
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
    if(s->fullscreen>=0&&s->apps[s->fullscreen]){
        app_draw(c,full(s),s->apps[s->fullscreen]);
        if(s->game_capture<0)canvas_cursor(c,w->px,w->py);
        return;
    }
    canvas_wallpaper(c,w->width,w->height,desktop_style.wallpaper);
    for(int z=0;z<w->count;++z)draw_window(c,s,w->z[z]);
    canvas_alpha(c,(Rect){0,0,w->width,WM_TOP},DARK,desktop_style.glass?165:255);
    canvas_alpha(c,(Rect){0,WM_TOP-1,w->width,1},RGB(180,211,245),60);
    Rect app=wm_menu_button(w);
    canvas_round(c,app,9,RGB(87,116,143),s->menu==1?125:60);
    canvas_icon(c,(Rect){app.x+6,app.y+5,22,22},ICON_APPS);
    canvas_text(c,(Rect){app.x+34,app.y+7,app.w-34,20},"Applications",TEXT,1);
    if(w->focus>=0)canvas_text(c,(Rect){157,11,w->width-490,20},wm_title(w->windows[w->focus].kind),MUTED,1);
    if(w->width>=900)canvas_text(c,(Rect){w->width-457,11,130,20},s->gpu_active?"SDMA / SSE2":"CPU / SSE2",MUTED,1);
    Rect sound=wm_settings_button(w);canvas_round(c,sound,9,CARD,190);canvas_icon(c,(Rect){sound.x+7,sound.y+5,22,22},ICON_SETTINGS);
    Rect net=wm_network_button(w);canvas_round(c,net,9,CARD,190);canvas_icon(c,(Rect){net.x+7,net.y+5,22,22},ICON_NETWORK);
    Rect clock=wm_clock(w);
    int clock_x=clock.x+clock.w-canvas_text_width(s->clock,1)-8;
    canvas_text(c,(Rect){clock_x,clock.y+7,clock.x+clock.w-clock_x,20},s->clock,TEXT,1);
    Rect power=wm_power_button(w);
    canvas_round(c,power,9,CARD,190);
    canvas_icon(c,(Rect){power.x+7,power.y+5,22,22},ICON_POWER);
    draw_dock(c,s);
    if(s->notice){
        Rect r=toast(s);canvas_shadow(c,r,9);canvas_round(c,r,9,PANEL,250);
        canvas_text(c,(Rect){r.x+12,r.y+7,r.w-24,21},s->notice,ACCENT,1);
    }
    if(s->menu)paint_menu(c,s);
    if(s->game_capture<0)canvas_cursor(c,w->px,w->py);
}
static void destroy_app(Desktop *s,int i){
    if(s->fullscreen==i){s->fullscreen=-1;wm_damage(&s->w,full(s));}
    if(s->game_capture==i){s->game_capture=-1;wm_damage(&s->w,wm_cursor(&s->w));}
    app_dispose(s->apps[i]);free(s->apps[i]);s->apps[i]=0;wm_close(&s->w,i);
}
static int open_app_ex(Desktop *s,enum AppKind kind,int smoke){
    if(s->w.count>=WM_MAX){notice(s,"Six windows are open. Close one first.");return -1;}
    App *a=malloc(sizeof *a);
    if(!a){notice(s,"Not enough memory to open a window.");return -1;}
    int i=wm_create(&s->w,kind);
    if(i<0){free(a);return -1;}
    s->apps[i]=a;
    if(kind==APP_DOOM&&smoke){
        memset(a,0,sizeof *a);a->kind=kind;
        a->data.doom=calloc(1,sizeof *a->data.doom);
        if(a->data.doom&&doom_peer_open(a->data.doom,"/usr/bin/doom",0))a->data.doom->failed=1;
    }else app_init(a,kind);
    if(kind==APP_WAYLAND&&a->data.wayland)wl_output_size(&a->data.wayland->core,(unsigned)s->w.width,(unsigned)s->w.height);
    return 0;
}
static int open_app(Desktop *s,enum AppKind kind){
    if(kind==APP_SETTINGS||kind==APP_NETWORK)for(int i=0;i<WM_MAX;++i)if(s->apps[i]&&s->apps[i]->kind==kind){wm_focus(&s->w,i);return 0;}
    return open_app_ex(s,kind,0);
}
/* Save only explicit appearance changes. An exclusive temporary file and
 * atomic rename avoid truncating a valid prior configuration. */
#define STYLE_FILE "/etc/aurora-desktop.conf"
#define STYLE_TEMP "/etc/.aurora-desktop.tmp"
static void style_load(void){
    char b[5];int fd=open(STYLE_FILE,O_RDONLY|O_NOFOLLOW|O_NONBLOCK);if(fd<0)return;
    ssize_t n=read(fd,b,sizeof b);close(fd);
    if(n==5&&b[0]=='1'&&b[1]>='0'&&b[1]<='2'&&b[2]>='0'&&b[2]<='3'&&b[3]>='0'&&b[3]<='1'&&b[4]=='\n')
        desktop_style=(DesktopStyle){(unsigned)(b[1]-'0'),(unsigned)(b[2]-'0'),(unsigned)(b[3]-'0')};
}
static void style_changed(Desktop *s,DesktopStyle old){
    if(old.wallpaper==desktop_style.wallpaper&&old.accent==desktop_style.accent&&old.glass==desktop_style.glass)return;
    wm_damage(&s->w,full(s));
    char b[]={'1',(char)('0'+desktop_style.wallpaper),(char)('0'+desktop_style.accent),(char)('0'+desktop_style.glass),'\n'};
    int fd=open(STYLE_TEMP,O_WRONLY|O_CREAT|O_EXCL|O_NOFOLLOW,0600);
    if(fd<0){notice(s,"Appearance applied; preference save unavailable.");return;}
    int ok=write(fd,b,sizeof b)==(ssize_t)sizeof b&&fsync(fd)==0;
    if(close(fd))ok=0;
    if(ok&&rename(STYLE_TEMP,STYLE_FILE)==0)return;
    (void)unlink(STYLE_TEMP);notice(s,"Appearance applied; preference save unavailable.");
}
static void changed(Desktop *s,int i){
    if(s->fullscreen==i)wm_damage(&s->w,full(s));
    else if(!s->w.windows[i].minimized)wm_damage(&s->w,wm_client(&s->w.windows[i]));
}
static void close_app(Desktop *s,int i){
    App *a=s->apps[i];if(!a)return;
    if(app_busy(a)){
        if(a->kind==APP_WAYLAND&&a->data.wayland){peer_request_close(a->data.wayland);notice(s,"Closing client window.");}
        else{app_cancel(a,1);notice(s,a->kind==APP_NETWORK?"Waiting for wireless operation to finish.":"Stopping active work before closing window.");}
        changed(s,i);
    }
    else destroy_app(s,i);
}
static int any_busy(const Desktop *s){
    for(int i=0;i<WM_MAX;++i)if(s->apps[i]&&app_busy(s->apps[i]))return 1;
    return 0;
}
/* The compositor retains the display and input lease. Only the installed
 * game receives the private frame/input socket. No framebuffer handoff. */
static DoomPeer *game(Desktop *s,int i){
    return i>=0&&i<WM_MAX&&s->apps[i]&&s->apps[i]->kind==APP_DOOM?s->apps[i]->data.doom:0;
}
static void game_reset(Desktop *s){
    for(int i=0;i<WM_MAX;++i){DoomPeer *p=game(s,i);if(p)(void)doom_peer_input(p,(DoomInput){DOOM_WIRE_RESYNC,0,0});}
    if(s->game_capture>=0)wm_resync(&s->w);
    s->game_capture=-1;wm_damage(&s->w,wm_cursor(&s->w));
}
static void fullscreen_toggle(Desktop *s,int i){
    if(!game(s,i))return;
    game_reset(s);
    if(s->fullscreen==i)s->fullscreen=-1;
    else {wm_focus(&s->w,i);s->fullscreen=i;s->menu=0;}
    wm_damage(&s->w,full(s));
}
static int launch_doom(Desktop *s,int fullscreen){
    const char *path="/usr/bin/doom",*wad="/usr/share/games/doom/game.wad";
    if(access(path,X_OK)||access(wad,R_OK)){notice(s,"Doom or its installed WAD is missing.");return 0;}
    for(int i=0;i<WM_MAX;++i)if(game(s,i)&&!game(s,i)->finished){
        wm_focus(&s->w,i);if(fullscreen&&s->fullscreen!=i)fullscreen_toggle(s,i);return 0;
    }
    if(open_app(s,APP_DOOM)==0){
        int i=s->w.focus;DoomPeer *p=game(s,i);
        if(!p||p->failed)notice(s,"Doom desktop transport could not start.");
        else if(fullscreen)fullscreen_toggle(s,i);
        else notice(s,"Click game to capture mouse; F12 releases, F11 fullscreen.");
    }
    return 0;
}
static int handle(Desktop *s,Action a){
    if(a.type!=ACT_NONE&&s->notice)notice(s,0);
    switch(a.type){
    case ACT_TERMINAL:open_app(s,APP_TERMINAL);break;
    case ACT_FILES:open_app(s,APP_FILES);break;
    case ACT_SYSTEM:open_app(s,APP_SYSTEM);break;
    case ACT_WAYLAND:open_app(s,APP_WAYLAND);break;
    case ACT_NETWORK:open_app(s,APP_NETWORK);break;
    case ACT_SETTINGS:open_app(s,APP_SETTINGS);break;
    case ACT_EXIT:s->menu=2;wm_damage(&s->w,full(s));break;
    case ACT_LAUNCHER:launcher_open(s);break;
    case ACT_DOOM:s->menu=7;wm_damage(&s->w,full(s));break;
    case ACT_CLOSE:close_app(s,a.slot);break;
    case ACT_CONTEXT:
        s->context_slot=a.slot;s->context_x=a.x;s->context_y=a.y;s->context_kind=a.slot<0?0:1;
        if(a.slot>=0&&s->apps[a.slot]&&app_file_context(s->apps[a.slot],wm_client(&s->w.windows[a.slot]),a.x,a.y))s->context_kind=2;
        s->menu=8;wm_damage(&s->w,full(s));break;
    case ACT_CLIENT:if(game(s,a.slot)&&game(s,a.slot)->pid>0){game_reset(s);s->game_capture=a.slot;wm_damage(&s->w,wm_cursor(&s->w));break;}if(s->apps[a.slot]){DesktopStyle old=desktop_style;if(app_click(s->apps[a.slot],wm_client(&s->w.windows[a.slot]),a.x,a.y))changed(s,a.slot);style_changed(s,old);}break;
    default:break;
    }
    return 0;
}
static int launch_item(Desktop *s,int i){
    s->menu=0;wm_damage(&s->w,full(s));
    switch(i){
    case 0:open_app(s,APP_TERMINAL);break;
    case 1:open_app(s,APP_FILES);break;
    case 2:open_app(s,APP_SYSTEM);break;
    case 3:s->menu=7;break;
    case 4:open_app(s,APP_WAYLAND);break;
    case 5:{DesktopStyle old=desktop_style;desktop_style.wallpaper=(desktop_style.wallpaper+1)%3;style_changed(s,old);break;}
    case 6:open_app(s,APP_NETWORK);break;
    case 7:open_app(s,APP_SETTINGS);break;
    }
    return 0;
}
static int menu_click(Desktop *s){
    Rect r=menu_box(s);int x=s->w.px,y=s->w.py,menu=s->menu;
    s->menu=0;wm_damage(&s->w,full(s));
    if(menu==8){
        int i=s->context_slot;
        for(int n=0;n<context_count(s);++n)if(rect_has(context_item(r,n),x,y)){
            if(s->context_kind==0){
                static const enum AppKind kinds[]={APP_TERMINAL,APP_FILES,APP_SETTINGS,APP_SETTINGS,APP_SYSTEM};
                if(n==3){DesktopStyle old=desktop_style;desktop_style.wallpaper=(desktop_style.wallpaper+1)%3;style_changed(s,old);}
                else open_app(s,kinds[n]);
            }else if(i>=0&&i<WM_MAX&&s->apps[i]){
                if(s->context_kind==2){static const enum FileAction acts[]={FILE_OPEN,FILE_NEW,FILE_RENAME,FILE_COPY,FILE_PASTE,FILE_DELETE,FILE_REFRESH,FILE_INFO,FILE_HIDDEN,FILE_CUT};app_file_action(s->apps[i],acts[n]);changed(s,i);}
                else if(n==0)wm_focus(&s->w,i);
                else if(n==1)wm_minimize(&s->w,i);
                else if(n==2){wm_focus(&s->w,i);wm_maximize(&s->w,i);}
                else close_app(s,i);
            }
            break;
        }
    }else if(menu==1){
        if(rect_has((Rect){r.x+12,r.y+46,r.w-24,31},x,y)){s->menu=1;return 0;}
        int visible=0;
        for(int i=0;i<LAUNCHER_COUNT;++i)if(launcher_match(s,i)&&rect_has(launcher_item(r,visible++),x,y))
            return launch_item(s,i);
    }else if(menu==7){
        if(rect_has(power_item(r,0),x,y))return launch_doom(s,0);
        if(rect_has(power_item(r,1),x,y))return launch_doom(s,1);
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
    if(s->gpu_child>0){int status;if(waitpid(s->gpu_child,&status,WNOHANG)!=0)s->gpu_child=0;}
    if(!s->clock[0]||now-s->clock_checked>=1000){
        int gpu=mirage_gfx(MIRAGE_AMDGPU_ACTIVE,0,0,0,0,0)==1;
        if(gpu!=s->gpu_active){s->gpu_active=gpu;wm_damage(&s->w,(Rect){0,0,s->w.width,WM_TOP});}
        char value[40]="Clock unavailable";
        struct timespec ts;struct tm tm;
        if(!clock_gettime(CLOCK_REALTIME,&ts)&&gmtime_r(&ts.tv_sec,&tm)){
            if(!strftime(value,sizeof value,"%a %b %d  %H:%M UTC",&tm))
                strcpy(value,"Clock unavailable");
        }
        s->clock_checked=now;
        if(strcmp(value,s->clock)){
            strcpy(s->clock,value);wm_damage(&s->w,wm_clock(&s->w));
        }
    }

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
        if(a->kind==APP_DOOM&&a->data.doom&&a->data.doom->finished){
            if(s->fullscreen==i){s->fullscreen=-1;wm_damage(&s->w,full(s));}
            if(s->game_capture==i)game_reset(s);
            if(!a->data.doom->failed&&!s->doom_smoke){destroy_app(s,i);continue;}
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
    int doom_smoke=argc==2&&!strcmp(argv[1],"--doom-window-smoke");
    int session=argc==2&&!strcmp(argv[1],"--session");
    if(argc==2&&!strcmp(argv[1],"--help")){
        puts("Usage: mirage-wm [--smoke|--wayland-smoke|--doom-window-smoke]\nCtrl+Esc exits, Alt+Tab switches windows, Ctrl+Space opens Applications. F11 Doom fullscreen, F12 release game mouse.");return 0;
    }
    if(argc!=1&&!smoke&&!session&&!wl_smoke&&!doom_smoke){fprintf(stderr,"Usage: mirage-wm [--smoke|--wayland-smoke|--doom-window-smoke]\n");return 2;}
    if(geteuid()!=0){fprintf(stderr,"mirage-wm: native graphics currently requires root\n");return 1;}
    signal(SIGINT,stop);signal(SIGTERM,stop);signal(SIGPIPE,SIG_IGN);
    Desktop s={0};s.running=1;s.fullscreen=s.game_capture=-1;s.doom_smoke=doom_smoke;
    // Start the opt-in stage3 hardware path only in a normal session.
    // Never run it during emulator smoke checks, and do not block the UI
    // waiting for firmware. Rootfs must actually contain the SDMA blob.
    if(!smoke&&!wl_smoke&&!doom_smoke&&
        mirage_gfx(MIRAGE_AMDGPU_ACTIVE,0,0,0,0,0)==0&&
        !access("/usr/lib/firmware/amdgpu/renoir_sdma.bin",R_OK)){
        s.gpu_child=fork();
        if(s.gpu_child==0){
            int fd=open("/dev/null",O_WRONLY);
            if(fd>=0){(void)dup2(fd,1);(void)dup2(fd,2);if(fd>2)close(fd);}
            else{close(1);close(2);}
            char *args[]={"amdgpu-init","--accelerate",0};
            execv("/usr/bin/amdgpu-init",args);_exit(127);
        }
    }
    if(display_open(&s.d)){fprintf(stderr,"mirage-wm: cannot acquire native display/input\n");return 1;}
    wm_init(&s.w,s.d.width,s.d.height);style_load();
    int buffered=s.d.front!=0;
    int err=doom_smoke?open_app_ex(&s,APP_DOOM,1)<0:(smoke||wl_smoke)?open_app(&s,wl_smoke?APP_WAYLAND:APP_TERMINAL)<0:0;
    unsigned smoke_loops=0;
    if(smoke&&!err)err=open_app(&s,APP_FILES)<0||open_app(&s,APP_SYSTEM)<0;
    while(!err&&s.running&&!stopping){
        tick(&s);
        Rect damage=wm_take_damage(&s.w);
        if(display_paint(&s.d,damage,paint,&s)){err=1;break;}
        if(damage.w&&damage.h&&!s.menu)for(int i=0;i<WM_MAX;++i)
            if(s.apps[i]&&!s.w.windows[i].minimized)app_presented(s.apps[i],(uint32_t)desktop_ticks());
        if(doom_smoke){
            DoomPeer *p=game(&s,0);
            if(!p||p->failed||++smoke_loops>5000){err=1;break;}
            if(p->finished){if(!p->frames)err=1;else desktop_sleep(200);break;}
            desktop_sleep(1);continue;
        }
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
                keys_resync(&s.keys);wm_resync(&s.w);game_reset(&s);
                for(int j=0;j<WM_MAX;++j)if(s.apps[j])app_pointer(s.apps[j],wm_client(&s.w.windows[j]),0,s.w.px,s.w.py,0,(uint32_t)desktop_ticks());
            }
            else if(e->type==MIRAGE_INPUT_MOUSE){
                DoomPeer *captured=game(&s,s.game_capture);
                if(captured&&s.game_capture==s.w.focus){
                    (void)doom_peer_input(captured,(DoomInput){DOOM_WIRE_MOUSE,e->code,e->value});
                    continue;
                }
                if(s.game_capture>=0)game_reset(&s);
                if(s.fullscreen>=0){
                    if(wm_pointer_modal(&s.w,mirage_mouse_dx(e),mirage_mouse_dy(e),e->code)){
                        s.game_capture=s.fullscreen;wm_damage(&s.w,wm_cursor(&s.w));
                    }
                    continue;
                }
                int before_focus=s.w.focus;
                int result=0;
                int was_dock=s.w.py>=s.w.height-WM_BOTTOM;

                if(s.menu){
                    unsigned prior=s.w.buttons;
                    if(wm_pointer_modal(&s.w,mirage_mouse_dx(e),mirage_mouse_dy(e),e->code))result=menu_click(&s);
                    else if(s.menu==8&&(s.w.buttons&2)&&!(prior&2)){s.menu=0;wm_damage(&s.w,full(&s));}
                    else if((s.menu==1||s.menu==8)&&(mirage_mouse_dx(e)||mirage_mouse_dy(e)))wm_damage(&s.w,menu_box(&s));
                }else result=handle(&s,wm_pointer(&s.w,mirage_mouse_dx(e),mirage_mouse_dy(e),e->code));
                if(was_dock||s.w.py>=s.w.height-WM_BOTTOM)
                    wm_damage(&s.w,(Rect){0,s.w.height-WM_BOTTOM-28,s.w.width,WM_BOTTOM+28});
                if(before_focus!=s.w.focus&&s.game_capture<0)game_reset(&s);
                if(result<0)err=1;
                if(!result)for(int j=0;j<WM_MAX;++j)if(s.apps[j]){
                    int allowed=!s.menu&&s.w.focus==j&&!s.w.windows[j].minimized&&s.w.capture<0&&!s.w.suppress;
                    app_pointer(s.apps[j],wm_client(&s.w.windows[j]),allowed,s.w.px,s.w.py,s.w.buttons,(uint32_t)desktop_ticks());
                }
                if(result)break;
            }else if(e->type==MIRAGE_INPUT_KEY){
                int ch=keys_text(&s.keys,e->code,e->value!=0),focus=s.w.focus;
                if(ch==27&&s.keys.ctrl)s.running=0;
                else if(e->code==0x030b){if(e->value&&game(&s,focus))fullscreen_toggle(&s,focus);}
                else if(e->code==0x030c){if(e->value)game_reset(&s);}
                else if(ch=='\t'&&s.keys.alt){if(s.fullscreen>=0)fullscreen_toggle(&s,s.fullscreen);game_reset(&s);wm_cycle(&s.w);}
                else if(s.keys.ctrl&&ch==' '&&s.fullscreen<0){game_reset(&s);if(s.menu){s.menu=0;wm_damage(&s.w,full(&s));}else launcher_open(&s);}
                else if(s.menu){
                    if(ch==27){s.menu=0;wm_damage(&s.w,full(&s));}
                    else if(s.menu==1){
                        size_t len=strlen(s.search);
                        if(ch=='\n'){
                            for(int n=0;n<LAUNCHER_COUNT;++n)if(launcher_match(&s,n)){
                                int result=launch_item(&s,n);if(result<0)err=1;break;
                            }
                        }else if(ch=='\b'&&len){s.search[len-1]=0;wm_damage(&s.w,menu_box(&s));}
                        else if(ch>=32&&ch<=126&&len<sizeof s.search-1){
                            s.search[len]=(char)ch;s.search[len+1]=0;wm_damage(&s.w,menu_box(&s));
                        }
                    }
                }
                else if(game(&s,focus))(void)doom_peer_input(game(&s,focus),(DoomInput){DOOM_WIRE_KEY,e->code,e->value});
                else if(focus>=0&&s.apps[focus]){
                    if((e->value&&app_special_key(s.apps[focus],e->code))||(ch&&app_key(s.apps[focus],ch)))changed(&s,focus);
                }
            }
        }
        int game_active=0;
        for(int i=0;i<WM_MAX;++i)if(game(&s,i)&&game(&s,i)->pid>0)game_active=1;
        desktop_sleep(game_active?1:10);
    }
    cleanup(&s);
    if(err){fprintf(stderr,"mirage-wm: session failed (display/input or allocation)\n");return 1;}
    if(doom_smoke&&!stopping)puts("mirage-wm: PASS (native Doom frame channel, compositor scanout; no WAD)");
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
