#ifndef MIRAGE_DESKTOP_APPS_H
#define MIRAGE_DESKTOP_APPS_H
#include "canvas.h"
#include <sys/types.h>
#define TERM_LINES 64
#define TERM_COLS 120
#define FILE_CAP 64
#define PATH_CAP 256
typedef struct {
    char lines[TERM_LINES][TERM_COLS+1];
    unsigned start,count,col;
    char command[256],cwd[PATH_CAP];
    unsigned command_len;
    pid_t child;
    int out_fd,group,exited,closing,exit_status;
    unsigned escape;
} Terminal;
typedef struct { char name[128]; unsigned char type; } FileEntry;
typedef struct {
    char path[PATH_CAP],message[128],preview[1024];
    FileEntry entries[FILE_CAP];
    unsigned count,offset,show_preview,limited;
} Files;
typedef struct { char text[1200]; uint64_t updated; } Monitor;
typedef struct {
    enum AppKind kind;
    union { Terminal terminal; Files files; Monitor monitor; } data;
} App;
void app_init(App *a,enum AppKind kind);
void app_draw(Canvas *c,Rect r,const App *a);
int app_key(App *a,int ch);
int app_click(App *a,Rect r,int x,int y);
int app_tick(App *a,uint64_t now);
int app_busy(const App *a);
void app_cancel(App *a,int force);
void app_dispose(App *a);
/* Exposed for regression tests; terminal output is bounded, not a VT emulation. */
void terminal_append(Terminal *t,const char *data,unsigned len);
int terminal_run(Terminal *t,const char *command);
int terminal_tick(Terminal *t);
#endif
