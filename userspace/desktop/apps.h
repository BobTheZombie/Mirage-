#ifndef MIRAGE_DESKTOP_APPS_H
#define MIRAGE_DESKTOP_APPS_H
#include "canvas.h"
#include "peer.h"
#include "doom_peer.h"
#include <sys/types.h>
#define TERM_LINES 128
#define TERM_HISTORY 16
#define TERM_COLS 120
#define FILE_CAP 256
#define FILE_HISTORY 12
#define PATH_CAP 256
typedef struct {
    char lines[TERM_LINES][TERM_COLS+1];
    unsigned start,count,col;
    char command[256],cwd[PATH_CAP];
    unsigned command_len,caret,scroll,history_count,history_cursor;
    char history[TERM_HISTORY][256];
    pid_t child;
    int out_fd,in_fd,group,exited,closing,exit_status;
    unsigned escape;
    char stdin_pending[256];
    unsigned stdin_len,stdin_sent,stdin_eof;
} Terminal;
typedef struct { char name[256]; unsigned char type; uint64_t size; } FileEntry;
typedef struct {
    char path[PATH_CAP],message[128],preview[1024];
    FileEntry entries[FILE_CAP];
    unsigned count,offset,show_preview,limited,grid,hidden;
    char filter[128],history[FILE_HISTORY][PATH_CAP];
    unsigned history_count,history_at,page_items;
    int selected,edit,closing,srcfd,dstfd,cut,last_clicked;
    uint64_t last_click;
    char input[PATH_CAP],clipboard[PATH_CAP],copy_target[PATH_CAP];
    unsigned input_len;
    uint64_t copied,copy_size;
    ino_t copy_inode;
} Files;
#define HISTORY 48
typedef struct {
    uint64_t updated,prior_user,prior_time,total_kb,available_kb,uptime_s,qfs_used,qfs_total;
    unsigned cpu_count,prior_cpus,used,cursor;
    uint8_t cpu[HISTORY],memory[HISTORY];
    int cpu_valid,mem_valid,qfs_valid;
} Monitor;
#define NETWORK_BSS_CAP 16
typedef struct {
    char bssid[18],ssid[129],security[8];
    int channel,rssi,hidden;
} NetworkBss;
typedef struct {
    uint64_t updated;
    char hardware[16384],firmware[96],supplicant[96],stage[96],message[128];
    NetworkBss bss[NETWORK_BSS_CAP];
    unsigned count,offset,page;
    pid_t child;
    int selected,present,firmware_ready,detected,live,ready,complete,prepared,quarantined,job,closing,details;
    int password_prompt,connected,control_fd,status_fd;
    unsigned password_len,status_len;
    char password[65],status_line[160],lease_line[160];
} Network;
typedef struct {
    uint64_t updated;
    int volume,muted,policy,volume_available,power_available,page;
    char message[96],cpu[4096];
} Settings;
typedef struct {
    enum AppKind kind;
    union { Terminal terminal; Files files; Monitor monitor; WlPeer *wayland; DoomPeer *doom; Network network; Settings settings; } data;
} App;
void app_init(App *a,enum AppKind kind);
void app_draw(Canvas *c,Rect r,const App *a);
int app_key(App *a,int ch);
int app_special_key(App *a,uint16_t code);
int app_click(App *a,Rect r,int x,int y);
/* Context commands share the same checked code paths as toolbar actions. */
enum FileAction { FILE_OPEN,FILE_NEW,FILE_RENAME,FILE_COPY,FILE_PASTE,FILE_DELETE,FILE_REFRESH,FILE_INFO,FILE_HIDDEN,FILE_CUT };
int app_file_action(App *a,enum FileAction action);
int app_file_context(App *a,Rect r,int x,int y);

void app_pointer(App *a,Rect r,int admitted,int x,int y,unsigned buttons,uint32_t ms);
int app_tick(App *a,uint64_t now);
int app_busy(const App *a);
void app_cancel(App *a,int force);
void app_dispose(App *a);
int app_closing(const App *a);
void app_presented(App *a,uint32_t ms);
void monitor_parse(Monitor *m,const char *cpu,const char *mem,const char *qfs,const char *uptime,uint64_t now);
/* Exposed for regression tests; terminal output is bounded, not a VT emulation. */
void network_refresh(Network *n,uint64_t now);
void network_parse(Network *n,const char *snapshot);
void terminal_append(Terminal *t,const char *data,unsigned len);
int terminal_run(Terminal *t,const char *command);
int terminal_tick(Terminal *t);
#endif
