#ifndef AURORA_WAYLAND_H
#define AURORA_WAYLAND_H
#include <stdint.h>
#include <stddef.h>
/* Version-1 core Wayland messages. Private pipe transport until Mirage has
 * AF_UNIX/SCM_RIGHTS and shared-memory import. No fd-bearing global exposed.
 * The Mirage inline buffer extension is intentionally bounded (96x96). */
#define WL_PIXELS (96u*96u)
#define WL_WIRE_MAX (WL_PIXELS*4u+32u)
#define WL_OBJ_MAX 64
#define WL_EVENTS_MAX 4096
typedef struct {
    uint8_t type[WL_OBJ_MAX],rx[WL_WIRE_MAX],tx[WL_EVENTS_MAX];
    size_t rx_len,tx_len;
    uint32_t buffer[WL_PIXELS],frame[WL_PIXELS];
    unsigned bw,bh,fw,fh,buffer_id,surface,pending,attach_set,callback[8],callbacks,ready_callbacks;
    unsigned failed,dirty;
    unsigned xdg_surface,toplevel,configure,configured;
    uint32_t serial;
} WlCore;
void wl_init(WlCore *w);
int wl_feed(WlCore *w,const void *data,size_t n);
void wl_consume(WlCore *w,size_t n);
int wl_presented(WlCore *w,uint32_t ms);
size_t wl_message(uint8_t *out,size_t cap,uint32_t object,uint16_t opcode,const uint32_t *words,size_t count);
size_t wl_bind(uint8_t *out,size_t cap,uint32_t registry,uint32_t global,const char *name,uint32_t id);
uint32_t wl_u32(const uint8_t *p);
void wl_put32(uint8_t *p,uint32_t n);
#endif
