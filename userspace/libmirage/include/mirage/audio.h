#ifndef _MIRAGE_AUDIO_H
#define _MIRAGE_AUDIO_H
#include <mirage/syscall.h>
#define MIRAGE_PCM_OPEN 0ul
#define MIRAGE_PCM_WRITE 1ul
#define MIRAGE_PCM_READ 2ul
#define MIRAGE_PCM_CLOSE 3ul
#define MIRAGE_PCM_DRAIN 4ul /* poll: outstanding physical PCM bytes */
#define MIRAGE_PCM_MASTER_GET 5ul /* low byte: volume; bit 8: mute */
#define MIRAGE_PCM_MASTER_SET 6ul /* root only; percent 0..100, mute 0 or 1 */
#define MIRAGE_PCM_PHYSICAL 0ul
#define MIRAGE_PCM_LOOPBACK 1ul
#define MIRAGE_PCM_MAX_IO 4096ul
/* 48kHz stereo S16LE, nonblocking and frame aligned. Write returns actual
 * accepted bytes (possibly zero). Physical playback is privileged and
 * polled; DRAIN starts a short buffer and returns remaining bytes, zero
 * when retired. CLOSE discards any outstanding PCM. Loopback is not hardware sound. */
static inline unsigned long mirage_pcm_open(unsigned long backend) {
    return mirage_syscall6(MIRAGE_SYS_AUDIO_CONTROL, MIRAGE_PCM_OPEN, backend,48000,2,16,0);
}
static inline unsigned long mirage_pcm_io(unsigned long op, unsigned long ptr, unsigned long len) {
    return mirage_syscall6(MIRAGE_SYS_AUDIO_CONTROL, op,ptr,len,0,0,0);
}
static inline unsigned long mirage_pcm_master_get(void) {
    return mirage_syscall6(MIRAGE_SYS_AUDIO_CONTROL,MIRAGE_PCM_MASTER_GET,0,0,0,0,0);
}
static inline unsigned long mirage_pcm_master_set(unsigned long percent,unsigned long mute) {
    return mirage_syscall6(MIRAGE_SYS_AUDIO_CONTROL,MIRAGE_PCM_MASTER_SET,percent,mute,0,0,0);
}
#endif
