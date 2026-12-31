#ifndef MIRAGE_DOOM_WIRE_H
#define MIRAGE_DOOM_WIRE_H
/* Private same-process-family stream. Fixed little-endian RGB565 frames
 * and eight-byte physical input records. No game assets or pointers. */
#include <stdint.h>
#define DOOM_WIRE_FD 3
#define DOOM_WIRE_W 320
#define DOOM_WIRE_H 200
#define DOOM_WIRE_PIXELS (DOOM_WIRE_W*DOOM_WIRE_H)
#define DOOM_WIRE_BYTES (DOOM_WIRE_PIXELS*2u)
#define DOOM_WIRE_KEY 1
#define DOOM_WIRE_RESYNC 3
#define DOOM_WIRE_MOUSE 4
typedef struct {uint16_t type,code;int32_t value;} DoomInput;
_Static_assert(sizeof(DoomInput)==8,"native wire size");
static inline uint16_t doom_pack_pixel(uint32_t v){
    return (uint16_t)(((v>>8)&0xf800)|((v>>5)&0x07e0)|((v>>3)&0x001f));
}
static inline uint32_t doom_unpack_pixel(uint16_t v){
    unsigned r=(v>>11)&31,g=(v>>5)&63,b=v&31;
    return ((r<<3|r>>2)<<16)|((g<<2|g>>4)<<8)|(b<<3|b>>2);
}
#endif
