/* Native PCM sound-effects mixer; no external audio libraries or assets. */
#ifndef MIRAGE_PCM_MIXER_H
#define MIRAGE_PCM_MIXER_H
#include <stddef.h>
#include <stdint.h>

#define PCM_RATE 48000u
#define PCM_VOICES 32
#define PCM_BLOCK_BYTES 4096u
#define PCM_TARGET_BYTES (5u * PCM_BLOCK_BYTES)
#define PCM_SAMPLE_LIMIT (1024u * 1024u)

struct pcm_sample {
    const uint8_t *data;
    uint32_t frames, rate;
};
struct pcm_voice {
    struct pcm_sample sample;
    uint64_t pos, step; /* Q32 sample positions */
    int left, right;
};
struct pcm_stream {
    struct pcm_voice voices[PCM_VOICES];
    int16_t block[PCM_BLOCK_BYTES / sizeof(int16_t)];
    size_t offset, bytes, outstanding;
    uint64_t submitted;
};

/* DMX digital SFX: unsigned 8-bit mono, LE header, 16 guard bytes at each end. */
int pcm_parse_sample(const uint8_t *data, size_t size, struct pcm_sample *out);
int pcm_start(struct pcm_stream *, int channel, struct pcm_sample, int volume, int sep);
void pcm_params(struct pcm_stream *, int channel, int volume, int sep);
void pcm_stop(struct pcm_stream *, int channel);
int pcm_playing(const struct pcm_stream *, int channel);
size_t pcm_render(struct pcm_stream *, int16_t *out, size_t frames);

/* Return a byte count, or -1 on error. All byte counts are frame aligned.
 * poll reports outstanding DMA+queue bytes and starts queued short buffers. */
struct pcm_transport {
    long (*poll)(void *);
    long (*write)(void *, const void *, size_t);
    void *context;
};
int pcm_pump(struct pcm_stream *, const struct pcm_transport *);
#endif
