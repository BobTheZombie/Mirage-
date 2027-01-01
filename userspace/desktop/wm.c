#include "wm.h"
#include <string.h>
static int min(int a,int b){return a<b?a:b;}
static int max(int a,int b){return a>b?a:b;}
static int clamp(int n,int lo,int hi){return max(lo,min(n,hi));}
Rect rect_intersect(Rect a,Rect b){
    int x=max(a.x,b.x),y=max(a.y,b.y);
    return (Rect){x,y,max(0,min(a.x+a.w,b.x+b.w)-x),max(0,min(a.y+a.h,b.y+b.h)-y)};
}
Rect rect_union(Rect a,Rect b){
    if(a.w<=0||a.h<=0)return b;
    if(b.w<=0||b.h<=0)return a;
    int x=min(a.x,b.x),y=min(a.y,b.y);
    return (Rect){x,y,max(a.x+a.w,b.x+b.w)-x,max(a.y+a.h,b.y+b.h)-y};
}
int rect_has(Rect r,int x,int y){return r.w>0&&r.h>0&&x>=r.x&&y>=r.y&&x-r.x<r.w&&y-r.y<r.h;}
static Rect screen(const Wm *s){return (Rect){0,0,s->width,s->height};}
static Rect workspace(const Wm *s){return (Rect){0,WM_TOP,s->width,s->height-WM_TOP-WM_BOTTOM};}
static Rect outer(Rect r){return (Rect){r.x-14,r.y-14,r.w+28,r.h+34};}
static Rect taskbar(const Wm *s){return (Rect){0,s->height-WM_BOTTOM-28,s->width,WM_BOTTOM+28};}
void wm_damage(Wm *s,Rect r){s->damage=rect_union(s->damage,rect_intersect(r,screen(s)));}
Rect wm_take_damage(Wm *s){Rect r=s->damage;s->damage=(Rect){0,0,0,0};return r;}
Rect wm_cursor(const Wm *s){return (Rect){s->px,s->py,15,21};}
Rect wm_client(const Window *w){return (Rect){w->box.x+6,w->box.y+WM_TITLE+4,w->box.w-12,w->box.h-WM_TITLE-12};}
Rect wm_menu_button(const Wm *s){(void)s;return (Rect){8,4,135,32};}
Rect wm_power_button(const Wm *s){return (Rect){s->width-44,4,36,32};}
Rect wm_settings_button(const Wm *s){return (Rect){s->width-324,4,36,32};}
Rect wm_network_button(const Wm *s){return (Rect){s->width-286,4,36,32};}
Rect wm_clock(const Wm *s){return (Rect){s->width-248,4,200,32};}
/* Center one floating dock for launch shortcuts and the open windows. The
 * same geometry drives drawing and input, with no clickable empty slots. */
Rect wm_dock(const Wm *s){
    int width=16+(WM_PINNED+s->count)*50+(s->count?10:0);
    return (Rect){(s->width-width)/2,s->height-WM_BOTTOM+8,width,56};
}
Rect wm_pin(const Wm *s,int i){
    Rect r=wm_dock(s);
    if(i<0||i>=WM_PINNED)return (Rect){0};
    return (Rect){r.x+8+i*50,r.y+3,46,50};
}
Rect wm_task(const Wm *s,int i){
    if(i<0||i>=WM_MAX||!s->windows[i].used)return (Rect){0};
    int n=0;for(int k=0;k<i;++k)if(s->windows[k].used)++n;
    Rect r=wm_dock(s);
    return (Rect){r.x+8+WM_PINNED*50+10+n*50,r.y+3,46,50};
}
static char lower(char c){return c>='A'&&c<='Z'?(char)(c+'a'-'A'):c;}
int wm_launcher_match(const char *name,const char *query){
    if(!*query)return 1;
    for(;*name;++name){
        const char *n=name,*q=query;
        while(*n&&*q&&lower(*n)==lower(*q)){++n;++q;}
        if(!*q)return 1;
    }
    return 0;
}
const char *wm_title(enum AppKind k){switch(k){case APP_TERMINAL:return "Terminal";case APP_FILES:return "Files";case APP_SYSTEM:return "System";case APP_WAYLAND:return "Wayland";case APP_DOOM:return "Doom";case APP_NETWORK:return "Network";case APP_SETTINGS:return "Settings";}return "?";}
static int min_width(const Wm *s,enum AppKind kind){return min(s->width,kind==APP_FILES||kind==APP_SETTINGS||kind==APP_NETWORK?500:WM_MIN_W);}
static int min_height(const Wm *s,enum AppKind kind){return min(workspace(s).h,kind==APP_FILES?300:kind==APP_SETTINGS?425:kind==APP_NETWORK?335:WM_MIN_H);}
static Rect fit(const Wm *s,Rect r,enum AppKind kind){
    Rect a=workspace(s);
    r.w=clamp(r.w,min_width(s,kind),a.w);
    r.h=clamp(r.h,min_height(s,kind),a.h);
    r.x=clamp(r.x,a.x,a.x+a.w-r.w);r.y=clamp(r.y,a.y,a.y+a.h-r.h);return r;
}
void wm_init(Wm *s,int w,int h){
    memset(s,0,sizeof *s);s->width=w;s->height=h;s->px=w/2;s->py=h/2;
    s->focus=s->capture=-1;s->damage=screen(s);
}
static void choose_focus(Wm *s){
    s->focus=-1;
    for(int n=s->count-1;n>=0;--n){int i=s->z[n];if(!s->windows[i].minimized){s->focus=i;break;}}
    if(s->focus>=0)wm_damage(s,outer(s->windows[s->focus].box));
}
void wm_focus(Wm *s,int i){
    if(i<0||i>=WM_MAX||!s->windows[i].used)return;
    if(s->focus>=0)wm_damage(s,outer(s->windows[s->focus].box));
    for(int n=0;n<s->count;++n)if(s->z[n]==i){
        for(int k=n;k+1<s->count;++k)s->z[k]=s->z[k+1];
        s->z[s->count-1]=i;break;
    }
    s->windows[i].minimized=0;s->focus=i;
    wm_damage(s,outer(s->windows[i].box));wm_damage(s,taskbar(s));wm_damage(s,(Rect){0,0,s->width,WM_TOP});
}
int wm_create(Wm *s,enum AppKind kind){
    if(s->count>=WM_MAX)return -1;
    for(int i=0;i<WM_MAX;++i)if(!s->windows[i].used){
        Rect box={24+i*34,WM_TOP+22+i*23,kind==APP_DOOM?660:kind==APP_TERMINAL?720:kind==APP_SYSTEM?560:kind==APP_SETTINGS?700:kind==APP_FILES?850:kind==APP_NETWORK?650:520,kind==APP_DOOM?460:kind==APP_TERMINAL?460:kind==APP_SYSTEM?430:kind==APP_SETTINGS?485:kind==APP_FILES?530:kind==APP_NETWORK?500:370};
        s->windows[i]=(Window){.used=1,.kind=kind,.box=fit(s,box,kind)};
        s->z[s->count++]=i;wm_focus(s,i);return i;
    }
    return -1;
}
void wm_close(Wm *s,int i){
    if(i<0||i>=WM_MAX||!s->windows[i].used)return;
    wm_damage(s,outer(s->windows[i].box));
    for(int n=0;n<s->count;++n)if(s->z[n]==i){
        for(int k=n;k+1<s->count;++k)s->z[k]=s->z[k+1];
        --s->count;break;
    }
    memset(&s->windows[i],0,sizeof s->windows[i]);if(s->capture==i)s->capture=-1;
    if(s->focus==i)choose_focus(s);
    wm_damage(s,taskbar(s));wm_damage(s,(Rect){0,0,s->width,WM_TOP});
}
void wm_minimize(Wm *s,int i){
    if(i<0||i>=WM_MAX||!s->windows[i].used)return;
    wm_damage(s,outer(s->windows[i].box));s->windows[i].minimized=1;
    if(s->capture==i)s->capture=-1;
    if(s->focus==i)choose_focus(s);
    wm_damage(s,taskbar(s));wm_damage(s,(Rect){0,0,s->width,WM_TOP});
}
void wm_maximize(Wm *s,int i){
    if(i<0||i>=WM_MAX||!s->windows[i].used)return;
    Window *w=&s->windows[i];wm_damage(s,outer(w->box));
    if(w->maximized){w->box=fit(s,w->restore,w->kind);w->maximized=0;}
    else{w->restore=w->box;w->box=workspace(s);w->maximized=1;}
    wm_damage(s,outer(w->box));
}
void wm_cycle(Wm *s){
    if(s->count==0)return;
    /* Raise the next lower visible window; if none, restore the first task. */
    for(int n=s->count-1;n>=0;--n){int i=s->z[n];if(i!=s->focus&&!s->windows[i].minimized){wm_focus(s,i);return;}}
    if(s->focus<0)wm_focus(s,s->z[s->count-1]);
}
void wm_resync(Wm *s){s->capture=-1;s->buttons=0;s->suppress=1;}
static Action action(enum WmAction a,int i,int x,int y){return(Action){a,i,x,y};}
static Action click(Wm *s){
    const int x=s->px,y=s->py;
    if(rect_has(wm_menu_button(s),x,y))return action(ACT_LAUNCHER,-1,x,y);
    if(rect_has(wm_settings_button(s),x,y))return action(ACT_SETTINGS,-1,x,y);
    if(rect_has(wm_network_button(s),x,y))return action(ACT_NETWORK,-1,x,y);
    if(rect_has(wm_power_button(s),x,y))return action(ACT_EXIT,-1,x,y);
    if(y<WM_TOP)return action(ACT_NONE,-1,x,y);
    if(y>=s->height-WM_BOTTOM){
        for(int i=0;i<WM_PINNED;++i)if(rect_has(wm_pin(s,i),x,y)){
            static const enum WmAction acts[]={ACT_TERMINAL,ACT_FILES,ACT_SYSTEM,ACT_WAYLAND,ACT_DOOM};
            return action(acts[i],-1,x,y);
        }
        for(int i=0;i<WM_MAX;++i)if(s->windows[i].used&&rect_has(wm_task(s,i),x,y)){
            if(s->focus==i&&!s->windows[i].minimized)wm_minimize(s,i);else wm_focus(s,i);
            break;
        }
        return action(ACT_NONE,-1,x,y);
    }
    for(int n=s->count-1;n>=0;--n){
        int i=s->z[n];Window *w=&s->windows[i];Rect r=w->box;
        if(w->minimized||!rect_has(r,x,y))continue;
        wm_focus(s,i);
        if(!w->maximized&&y<r.y+6){
            s->capture=i;s->resize=4|(x<r.x+12?1:0)|(x>=r.x+r.w-12?2:0);
        }else if(y<r.y+WM_TITLE){
            int right=r.x+r.w;
            if(x>=right-30)return action(ACT_CLOSE,i,x,y);
            if(x>=right-60){wm_maximize(s,i);return action(ACT_NONE,i,x,y);}
            if(x>=right-90){wm_minimize(s,i);return action(ACT_NONE,i,x,y);}
            if(!w->maximized){s->capture=i;s->resize=0;}
        }else if(!w->maximized){
            int edges=(x<r.x+6?1:0)|(x>=r.x+r.w-6?2:0)|(y>=r.y+r.h-6?8:0);
            if(x>=r.x+r.w-15&&y>=r.y+r.h-15)edges=2|8;
            if(edges){s->capture=i;s->resize=edges;}
            else if(rect_has(wm_client(w),x,y))return action(ACT_CLIENT,i,x,y);
        }else if(rect_has(wm_client(w),x,y))return action(ACT_CLIENT,i,x,y);
        if(s->capture==i){s->grab_x=x;s->grab_y=y;s->original=r;}
        return action(ACT_NONE,i,x,y);
    }
    return action(ACT_NONE,-1,x,y);
}
Action wm_pointer(Wm *s,int dx,int dy,unsigned buttons){
    Rect before=wm_cursor(s);
    s->px=clamp(s->px+clamp(dx,-32768,32767),0,s->width-1);
    s->py=clamp(s->py+clamp(dy,-32768,32767),0,s->height-1);
    if(dx||dy){wm_damage(s,before);wm_damage(s,wm_cursor(s));}
    buttons&=7;unsigned prev=s->buttons;s->buttons=buttons;
    if(s->suppress){if(!buttons)s->suppress=0;return action(ACT_NONE,-1,0,0);}
    if((buttons&2)&&!(prev&2)&&!(buttons&1)&&!(prev&1)){
        int x=s->px,y=s->py;
        if(y>=s->height-WM_BOTTOM){
            for(int i=0;i<WM_MAX;++i)if(s->windows[i].used&&rect_has(wm_task(s,i),x,y))
                return action(ACT_CONTEXT,i,x,y);
        }else if(y>=WM_TOP){
            for(int n=s->count-1;n>=0;--n){
                int i=s->z[n];Window *w=&s->windows[i];
                if(!w->minimized&&rect_has(w->box,x,y)){
                    if(w->kind==APP_WAYLAND&&rect_has(wm_client(w),x,y))return action(ACT_NONE,-1,x,y);
                    wm_focus(s,i);return action(ACT_CONTEXT,i,x,y);
                }
            }
            return action(ACT_CONTEXT,-1,x,y);
        }
        return action(ACT_NONE,-1,x,y);
    }
    if(!(buttons&1)){s->capture=-1;return action(ACT_NONE,-1,0,0);}
    if(!(prev&1))return click(s);
    if(s->capture>=0){
        Window *w=&s->windows[s->capture];Rect r=s->original;
        int mx=s->px-s->grab_x,my=s->py-s->grab_y;
        if(s->resize){
            if(s->resize&1){int x=clamp(r.x+mx,0,r.x+r.w-min_width(s,w->kind));r.w+=r.x-x;r.x=x;}
            if(s->resize&2)r.w=clamp(r.w+mx,min_width(s,w->kind),s->width-r.x);
            if(s->resize&4){int y=clamp(r.y+my,WM_TOP,r.y+r.h-min_height(s,w->kind));r.h+=r.y-y;r.y=y;}
            if(s->resize&8)r.h=clamp(r.h+my,min_height(s,w->kind),s->height-WM_BOTTOM-r.y);
        }else{r.x+=mx;r.y+=my;}
        r=fit(s,r,w->kind);
        if(r.x!=w->box.x||r.y!=w->box.y||r.w!=w->box.w||r.h!=w->box.h){
            wm_damage(s,outer(w->box));w->box=r;wm_damage(s,outer(r));
        }
    }
    return action(ACT_NONE,-1,0,0);
}

int wm_pointer_modal(Wm *s,int dx,int dy,unsigned buttons){
    Rect before=wm_cursor(s);
    s->px=clamp(s->px+clamp(dx,-32768,32767),0,s->width-1);
    s->py=clamp(s->py+clamp(dy,-32768,32767),0,s->height-1);
    if(dx||dy){wm_damage(s,before);wm_damage(s,wm_cursor(s));}
    unsigned prev=s->buttons;s->buttons=buttons&7;s->capture=-1;
    if(s->suppress){if(!s->buttons)s->suppress=0;return 0;}
    return !(prev&1)&&(s->buttons&1);
}
