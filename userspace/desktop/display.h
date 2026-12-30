#ifndef MIRAGE_DESKTOP_DISPLAY_H
#define MIRAGE_DESKTOP_DISPLAY_H
#include "canvas.h"
#include <mirage/input.h>
typedef struct {
    int width,height,grabbed;
    unsigned long handle;
    uint32_t *pixels;
} Display;
typedef void (*Paint)(Canvas *,void *);
int display_open(Display *d);
void display_close(Display *d);
int display_paint(Display *d,Rect damage,Paint paint,void *ctx);
int display_input(struct mirage_key_event *events,unsigned count);
void desktop_sleep(unsigned ms);
uint64_t desktop_ticks(void);
#endif
