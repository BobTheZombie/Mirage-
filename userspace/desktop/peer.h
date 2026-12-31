#ifndef AURORA_WAYLAND_PEER_H
#define AURORA_WAYLAND_PEER_H
#include "wayland.h"
#include <sys/types.h>
typedef struct {
    WlCore core;
    int rx,tx,closing,failed,finished;
    unsigned close_ticks;
    pid_t pid;
} WlPeer;
int peer_open(WlPeer *p,const char *program);
int peer_tick(WlPeer *p);
void peer_cancel(WlPeer *p);
void peer_request_close(WlPeer *p);
void peer_dispose(WlPeer *p);
#endif
