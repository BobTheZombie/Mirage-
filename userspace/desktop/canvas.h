#ifndef MIRAGE_DESKTOP_CANVAS_H
#define MIRAGE_DESKTOP_CANVAS_H
#include "wm.h"
#include <stdint.h>
typedef struct { Rect bounds,clip; uint32_t *pixels; } Canvas;
#define RGB(r,g,b) ((((uint32_t)(r))<<16)|(((uint32_t)(g))<<8)|(uint32_t)(b))
#define DESK_BG RGB(17,24,45)
#define PANEL RGB(30,38,59)
#define CARD RGB(42,53,78)
#define BORDER RGB(75,91,117)
#define TEXT RGB(236,241,251)
#define MUTED RGB(166,181,204)
#define ACCENT (canvas_accent())
#define DARK RGB(15,21,36)
enum Icon { ICON_TERMINAL,ICON_FOLDER,ICON_SYSTEM,ICON_DOOM,ICON_POWER,ICON_APPS,ICON_WALLPAPER,ICON_WAYLAND,ICON_FILE,ICON_NETWORK,ICON_SOUND,ICON_SETTINGS };
typedef struct { unsigned wallpaper,accent,glass; } DesktopStyle;
extern DesktopStyle desktop_style;
uint32_t canvas_accent(void);
void canvas_glass(Canvas *c,Rect r,int radius,uint32_t tint,unsigned opacity);
void canvas_rect(Canvas *c,Rect r,uint32_t color);
void canvas_outline(Canvas *c,Rect r,uint32_t color);
void canvas_alpha(Canvas *c,Rect r,uint32_t color,unsigned a);
void canvas_round(Canvas *c,Rect r,int radius,uint32_t color,unsigned a);
void canvas_shadow(Canvas *c,Rect r,int radius);
void canvas_text(Canvas *c,Rect r,const char *text,uint32_t color,int scale);
void canvas_mono(Canvas *c,Rect r,const char *text,uint32_t color);
int canvas_text_width(const char *s,int scale);
void canvas_button(Canvas *c,Rect r,const char *label,int selected);
void canvas_cursor(Canvas *c,int x,int y);
void canvas_icon(Canvas *c,Rect r,enum Icon icon);
void canvas_wallpaper(Canvas *c,int width,int height,unsigned theme);
void canvas_image(Canvas *c,Rect r,const uint32_t *p,int w,int h,int alpha);
#endif
