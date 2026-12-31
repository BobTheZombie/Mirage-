#ifndef AURORA_DISPLAY_TEST_ABI_H
#define AURORA_DISPLAY_TEST_ABI_H
/* Host test shim only. Native builds always include the real Mirage SDK. */
#include <stdint.h>
#define MIRAGE_GFX_INFO 0ul
#define MIRAGE_GFX_CREATE 1ul
#define MIRAGE_GFX_DESTROY 2ul
#define MIRAGE_GFX_UPLOAD 3ul
#define MIRAGE_GFX_PRESENT 6ul
#define MIRAGE_GFX_SYSTEM 0ul
#define MIRAGE_INPUT_GRAB 0ul
#define MIRAGE_INPUT_READ 1ul
#define MIRAGE_INPUT_RELEASE 2ul
struct mirage_key_event {uint16_t type,code;int32_t value;uint64_t timestamp_ns;};
struct mirage_gfx_info {uint64_t width,height,pitch,bits_per_pixel;};
unsigned long mirage_gfx(unsigned long,unsigned long,unsigned long,unsigned long,unsigned long,unsigned long);
unsigned long mirage_input(unsigned long,unsigned long,unsigned long);
int mirage_error_to_errno(unsigned long);
static inline uint64_t mirage_gfx_pair(uint32_t x,uint32_t y){return (uint64_t)x<<32|y;}
#endif
