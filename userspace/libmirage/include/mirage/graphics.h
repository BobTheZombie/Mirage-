#ifndef _MIRAGE_GRAPHICS_H
#define _MIRAGE_GRAPHICS_H
#include <stdint.h>
#include <mirage/syscall.h>

/* Native graphics v1. All results are raw Mirage syscall results. A
 * successful submit returns a completed CPU fence, not a GPU IRQ fence.
 * Handles are process-owned, non-inheritable, and close-on-exec. */
#define MIRAGE_GFX_INFO     0ul
#define MIRAGE_GFX_CREATE   1ul
#define MIRAGE_GFX_DESTROY  2ul
#define MIRAGE_GFX_UPLOAD   3ul
#define MIRAGE_GFX_DOWNLOAD 4ul
#define MIRAGE_GFX_SUBMIT   5ul
#define MIRAGE_GFX_PRESENT  6ul
#define MIRAGE_AMDGPU_STAGE 7ul
#define MIRAGE_AMDGPU_STAGING_TEST 8ul
#define MIRAGE_AMDGPU_FIRMWARE_MASK 9ul
#define MIRAGE_AMDGPU_PSP_QUERY 10ul
#define MIRAGE_AMDGPU_PSP_RING_TEST 11ul
#define MIRAGE_DMA_STAGING_TEST 12ul
#define MIRAGE_DMA_DOMAIN_TEST 13ul
#define MIRAGE_AX200_DMA_TEST 14ul
#define MIRAGE_AMDGPU_ACCELERATE 15ul
#define MIRAGE_AMDGPU_ACTIVE 16ul
#define MIRAGE_GFX_SYSTEM   0ul
#define MIRAGE_GFX_PINNED   1ul
#define MIRAGE_GFX_FILL     1ul
#define MIRAGE_GFX_COPY     2ul
#define MIRAGE_GFX_MAX_TRANSFER (1024ul*1024ul)
#define MIRAGE_GFX_MAX_COMMANDS 16ul
struct mirage_gfx_info {
    uint64_t width, height, pitch, bits_per_pixel;
};
struct mirage_gfx_command {
    uint64_t opcode, dst, src, dst_offset, src_offset, bytes, value, reserved;
};
static inline unsigned long mirage_gfx(unsigned long op, unsigned long a,
        unsigned long b, unsigned long c, unsigned long d, unsigned long e) {
    return mirage_syscall6(MIRAGE_SYS_GRAPHICS_CONTROL,op,a,b,c,d,e);
}
static inline uint64_t mirage_gfx_pair(uint32_t x,uint32_t y) {
    return ((uint64_t)x<<32)|y;
}
#endif
