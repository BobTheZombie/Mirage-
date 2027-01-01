#ifndef MIRAGE_WM_H
#define MIRAGE_WM_H
/* Pure, bounded window policy. No framebuffer, syscalls or client pointers. */
#include <stdint.h>
#define WM_MAX 6
#define WM_TOP 40
#define WM_BOTTOM 80
#define WM_PINNED 5
#define WM_TITLE 42
#define WM_MIN_W 280
#define WM_MIN_H 160
typedef struct { int x,y,w,h; } Rect;
enum AppKind { APP_TERMINAL, APP_FILES, APP_SYSTEM, APP_WAYLAND, APP_DOOM, APP_NETWORK, APP_SETTINGS };
enum WmAction { ACT_NONE, ACT_TERMINAL, ACT_FILES, ACT_SYSTEM, ACT_DOOM, ACT_WAYLAND, ACT_NETWORK, ACT_SETTINGS, ACT_EXIT, ACT_LAUNCHER, ACT_CLOSE, ACT_CLIENT, ACT_CONTEXT };
typedef struct { enum WmAction type; int slot,x,y; } Action;
typedef struct { int used,minimized,maximized; enum AppKind kind; Rect box,restore; } Window;
typedef struct {
    int width,height,px,py,focus,capture,resize,grab_x,grab_y,suppress;
    unsigned buttons;
    int z[WM_MAX],count;
    Window windows[WM_MAX];
    Rect damage,original;
} Wm;
Rect rect_intersect(Rect a,Rect b);
Rect rect_union(Rect a,Rect b);
int rect_has(Rect r,int x,int y);
void wm_init(Wm *s,int w,int h);
void wm_damage(Wm *s,Rect r);
Rect wm_take_damage(Wm *s);
int wm_create(Wm *s,enum AppKind kind);
void wm_close(Wm *s,int i);
void wm_focus(Wm *s,int i);
void wm_minimize(Wm *s,int i);
void wm_maximize(Wm *s,int i);
void wm_cycle(Wm *s);
void wm_resync(Wm *s);
Action wm_pointer(Wm *s,int dx,int dy,unsigned buttons);
int wm_pointer_modal(Wm *s,int dx,int dy,unsigned buttons);
Rect wm_client(const Window *w);
Rect wm_cursor(const Wm *s);
Rect wm_menu_button(const Wm *s);
Rect wm_power_button(const Wm *s);
Rect wm_clock(const Wm *s);
Rect wm_settings_button(const Wm *s);
Rect wm_network_button(const Wm *s);
Rect wm_dock(const Wm *s);
Rect wm_pin(const Wm *s,int i);
Rect wm_task(const Wm *s,int i);
int wm_launcher_match(const char *name,const char *query);
const char *wm_title(enum AppKind kind);
#endif
