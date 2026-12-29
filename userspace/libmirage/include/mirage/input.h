#ifndef _MIRAGE_INPUT_H
#define _MIRAGE_INPUT_H
#include <stdint.h>
#include <mirage/syscall.h>
#define MIRAGE_INPUT_GRAB 0ul
#define MIRAGE_INPUT_READ 1ul
#define MIRAGE_INPUT_RELEASE 2ul
#define MIRAGE_INPUT_KEY 1u
#define MIRAGE_INPUT_RESYNC 3u
struct mirage_key_event {
    uint16_t type, code;
    int32_t value;
    uint64_t timestamp_ns; /* dequeue timestamp, monotonic */
};
/* type 3 (resync) means all previously held keys must be released. */
static inline unsigned long mirage_input(unsigned long op, unsigned long ptr, unsigned long count) {
    return mirage_syscall6(MIRAGE_SYS_INPUT_CONTROL, op, ptr, count, 0, 0, 0);
}
#endif
