#ifndef _MIRAGE_INPUT_H
#define _MIRAGE_INPUT_H
#include <stdint.h>
#include <mirage/syscall.h>
#define MIRAGE_INPUT_GRAB 0ul
#define MIRAGE_INPUT_READ 1ul
#define MIRAGE_INPUT_RELEASE 2ul
#define MIRAGE_INPUT_KEY 1u
#define MIRAGE_INPUT_RESYNC 3u
#define MIRAGE_INPUT_MOUSE 4u
#define MIRAGE_MOUSE_LEFT 1u
#define MIRAGE_MOUSE_RIGHT 2u
#define MIRAGE_MOUSE_MIDDLE 4u
struct mirage_key_event {
    uint16_t type, code;
    int32_t value;
    uint64_t timestamp_ns; /* dequeue timestamp, monotonic */
};
/* Type 1 reports raw press/release (value 1/0). Printable main keys have
 * code 0x0200 | unshifted US ASCII, and printable keypad keys use 0x0600 |
 * unshifted ASCII. These are physical identities, not typed characters;
 * modifiers and locks are reported separately. */
/* Type 4 uses code = full current button mask and value = two packed signed
 * 16-bit deltas (low X, high Y; right/down positive). One record is atomic.
 * Type 3 (resync) releases all held keys and buttons; a pointer snapshot may
 * follow. Mouse records are delivered only to the foreground raw owner. */
static inline int mirage_mouse_dx(const struct mirage_key_event *e) {
    return (int16_t)((uint32_t)e->value & 0xffffu);
}
static inline int mirage_mouse_dy(const struct mirage_key_event *e) {
    return (int16_t)((uint32_t)e->value >> 16);
}
static inline unsigned long mirage_input(unsigned long op, unsigned long ptr, unsigned long count) {
    return mirage_syscall6(MIRAGE_SYS_INPUT_CONTROL, op, ptr, count, 0, 0, 0);
}
#endif
