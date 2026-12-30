#ifndef MIRAGE_DESKTOP_CANVAS_H
#define MIRAGE_DESKTOP_CANVAS_H
#include "wm.h"
#include <stdint.h>
/* BGRX8888 little endian. Canvas is a single tightly packed damage strip. */
typedef struct { Rect bounds,clip; uint32_t *pixels; } Canvas;
#define RGB(r,g,b) ((((uint32_t)(r))<<16)|(((uint32_t)(g))<<8)|(uint32_t)(b))
#define DESK_BG RGB(17,33,48)
#define PANEL RGB(24,42,59)
#define CARD RGB(34,53,71)
#define BORDER RGB(69,95,115)
#define TEXT RGB(228,239,246)
#define MUTED RGB(153,179,197)
#define ACCENT RGB(77,194,191)
#define DARK RGB(10,24,35)
void canvas_rect(Canvas *c,Rect r,uint32_t color);
void canvas_outline(Canvas *c,Rect r,uint32_t color);
void canvas_text(Canvas *c,Rect r,const char *text,uint32_t color,int scale);
void canvas_button(Canvas *c,Rect r,const char *label,int selected);
void canvas_cursor(Canvas *c,int x,int y);
#endif
