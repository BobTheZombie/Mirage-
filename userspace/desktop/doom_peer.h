#ifndef MIRAGE_DOOM_PEER_H
#define MIRAGE_DOOM_PEER_H
#include "doom_wire.h"
#include <sys/types.h>
#include <stddef.h>
typedef struct {
    pid_t pid;
    int fd,failed,closing,finished,ready;
    unsigned frames;
    size_t received,tx_len;
    int resync_pending;
    unsigned char tx[256*sizeof(DoomInput)];
    uint16_t incoming[DOOM_WIRE_PIXELS];
    uint32_t pixels[DOOM_WIRE_PIXELS];
} DoomPeer;
int doom_peer_open(DoomPeer *p,const char *program,const char *wad);
int doom_peer_tick(DoomPeer *p);
int doom_peer_input(DoomPeer *p,DoomInput event);
void doom_peer_cancel(DoomPeer *p);
void doom_peer_dispose(DoomPeer *p);
#endif
