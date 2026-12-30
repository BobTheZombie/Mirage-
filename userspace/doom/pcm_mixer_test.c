#include "pcm_mixer.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>

struct fake_pcm {
    size_t used, limit, pending, polls;
    int fail;
    uint8_t data[PCM_TARGET_BYTES];
};
static long fake_poll(void *p)
{
    struct fake_pcm *f = p;
    ++f->polls;
    return (long)f->pending;
}
static long fake_write(void *p, const void *data, size_t n)
{
    struct fake_pcm *f = p;
    if (f->fail) return -1;
    if (n > f->limit) n = f->limit;
    assert(f->used + n <= sizeof(f->data));
    memcpy(f->data + f->used, data, n);
    f->used += n;
    f->pending += n;
    return (long)n;
}
int main(void)
{
    uint8_t raw[8 + 32 + 80] = {3, 0, 0x40, 0x1f, 112, 0, 0, 0};
    memset(raw + 24, 255, 80);
    struct pcm_sample sample;
    assert(pcm_parse_sample(raw, sizeof(raw), &sample));
    assert(sample.frames == 80 && sample.rate == 8000 && sample.data == raw + 24);
    assert(!pcm_parse_sample(raw, 7, &sample));
    assert(!pcm_parse_sample(raw, sizeof(raw)-1, &sample));
    raw[0] = 2;
    assert(!pcm_parse_sample(raw, sizeof(raw), &sample));
    raw[0] = 3; raw[2] = 0; raw[3] = 0;
    assert(!pcm_parse_sample(raw, sizeof(raw), &sample));
    raw[2] = 0x40; raw[3] = 0x1f;
    assert(pcm_parse_sample(raw, sizeof(raw), &sample));

    struct pcm_stream s = {0};
    int16_t out[2048];
    assert(pcm_start(&s, -1, sample, 127, 0) == -1);
    assert(pcm_start(&s, PCM_VOICES, sample, 127, 0) == -1);
    assert(pcm_start(&s, 0, sample, 127, 0) == 0);
    /* Fixed point rate truncation tolerates one final output frame. */
    size_t produced = pcm_render(&s, out, 1024);
    assert(produced >= 480 && produced <= 481 && !pcm_playing(&s, 0));
    for (size_t i = 0; i < produced; ++i)
        assert(out[2*i] == 16256 && out[2*i+1] == 0);
    assert(pcm_start(&s, 1, sample, 127, 254) == 1);
    assert(pcm_render(&s, out, 1) == 1 && out[0] == 0 && out[1] == 16256);
    pcm_params(&s, 1, 0, 127);
    assert(pcm_render(&s, out, 1) == 1 && out[0] == 0 && out[1] == 0);
    pcm_stop(&s, 1);
    assert(!pcm_render(&s, out, 1));

    uint8_t negative[] = {0, 128, 255};
    struct pcm_sample fast = {negative, 3, 48000};
    assert(pcm_start(&s, 0, fast, 127, 127) == 0);
    assert(pcm_render(&s, out, 3) == 3);
    assert(out[0] == -16384 && out[2] == 0 && out[4] == 16256);
    for (int c = 0; c < PCM_VOICES; ++c)
        assert(pcm_start(&s, c, fast, 127, 127) == c);
    assert(pcm_render(&s, out, 3) == 3);
    assert(out[0] == -32768 && out[2] == 0 && out[4] == 32767);
    assert(!pcm_render(&s, out, 1));

    struct pcm_stream reference = {0};
    assert(pcm_start(&reference, 0, sample, 127, 127) == 0);
    produced = pcm_render(&reference, out, 1024);
    struct fake_pcm f = {.limit = 16};
    struct pcm_transport t = {fake_poll, fake_write, &f};
    memset(&s, 0, sizeof(s));
    assert(pcm_start(&s, 0, sample, 127, 127) == 0);
    assert(!pcm_pump(&s, &t) && f.used == 16 && s.offset == 16 && f.polls == 2);
    f.limit = 0;
    assert(!pcm_pump(&s, &t) && f.used == 16 && s.offset == 16);
    f.limit = PCM_BLOCK_BYTES;
    assert(!pcm_pump(&s, &t) && f.used == produced * 4);
    assert(s.submitted == f.used && !memcmp(f.data, out, f.used));
    f.pending = 0;
    assert(!pcm_pump(&s, &t) && s.outstanding == 0);
    size_t old_polls = f.polls;
    assert(!pcm_pump(&s, &t) && f.polls == old_polls);
    f.fail = 1;
    assert(pcm_start(&s, 0, sample, 127, 127) == 0);
    assert(pcm_pump(&s, &t) == -1);

    /* Long sound cannot exceed the bounded lead target in one update. */
    uint8_t long_sample[8192];
    memset(long_sample, 200, sizeof(long_sample));
    memset(&s, 0, sizeof(s));
    memset(&f, 0, sizeof(f)); f.limit = PCM_BLOCK_BYTES;
    assert(pcm_start(&s, 0, (struct pcm_sample){long_sample,sizeof(long_sample),48000},127,127)==0);
    assert(!pcm_pump(&s, &t) && f.used == PCM_TARGET_BYTES);
    assert(!pcm_pump(&s, &t) && f.used == PCM_TARGET_BYTES);
    puts("Mirage PCM mixer: PASS (DMX, resampling, pan, clipping, stop, partial/zero writes, lead bound, failure)");
}
