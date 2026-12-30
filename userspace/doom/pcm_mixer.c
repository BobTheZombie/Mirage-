#include "pcm_mixer.h"

int pcm_parse_sample(const uint8_t *d, size_t n, struct pcm_sample *out)
{
    if (!d || !out || n < 8 || n > PCM_SAMPLE_LIMIT || d[0] != 3 || d[1] != 0)
        return 0;
    uint32_t rate = (uint32_t)d[2] | (uint32_t)d[3] << 8;
    uint32_t count = (uint32_t)d[4] | (uint32_t)d[5] << 8 |
                     (uint32_t)d[6] << 16 | (uint32_t)d[7] << 24;
    if (rate < 4000 || count <= 32 || count > n - 8)
        return 0;
    *out = (struct pcm_sample){d + 8 + 16, count - 32, rate};
    return 1;
}

static int clamp(int n, int lo, int hi)
{
    return n < lo ? lo : n > hi ? hi : n;
}
int pcm_playing(const struct pcm_stream *s, int c)
{
    return c >= 0 && c < PCM_VOICES && s->voices[c].sample.data != NULL;
}
static int active(const struct pcm_stream *s)
{
    for (int c = 0; c < PCM_VOICES; ++c)
        if (pcm_playing(s, c)) return 1;
    return 0;
}
void pcm_stop(struct pcm_stream *s, int c)
{
    if (c >= 0 && c < PCM_VOICES) s->voices[c] = (struct pcm_voice){0};
}
void pcm_params(struct pcm_stream *s, int c, int volume, int sep)
{
    if (!pcm_playing(s, c)) return;
    volume = clamp(volume, 0, 127);
    sep = clamp(sep, 0, 254);
    /* Center feeds both channels at equal gain; leave 6 dB mixing headroom. */
    s->voices[c].left = volume * clamp(254 - sep, 0, 127);
    s->voices[c].right = volume * clamp(sep, 0, 127);
}
int pcm_start(struct pcm_stream *s, int c, struct pcm_sample a, int volume, int sep)
{
    if (c < 0 || c >= PCM_VOICES || !a.data || !a.frames ||
        a.frames > PCM_SAMPLE_LIMIT || a.rate < 4000 || a.rate > 65535)
        return -1;
    s->voices[c] = (struct pcm_voice){
        .sample = a, .step = ((uint64_t)a.rate << 32) / PCM_RATE
    };
    pcm_params(s, c, volume, sep);
    return c;
}
size_t pcm_render(struct pcm_stream *s, int16_t *out, size_t frames)
{
    size_t f = 0;
    for (; f < frames; ++f) {
        int32_t left = 0, right = 0;
        int playing = 0;
        for (int c = 0; c < PCM_VOICES; ++c) {
            struct pcm_voice *v = &s->voices[c];
            if (!v->sample.data) continue;
            playing = 1;
            uint32_t i = (uint32_t)(v->pos >> 32);
            uint32_t frac = (uint32_t)v->pos >> 16;
            int32_t a = ((int32_t)v->sample.data[i] - 128) * 256;
            int32_t b = i + 1 < v->sample.frames ?
                ((int32_t)v->sample.data[i+1] - 128) * 256 : a;
            int32_t value = a + (int32_t)(((int64_t)(b - a) * frac) / 65536);
            left += value * v->left / (2 * 127 * 127);
            right += value * v->right / (2 * 127 * 127);
            v->pos += v->step;
            if (v->pos >= ((uint64_t)v->sample.frames << 32))
                pcm_stop(s, c);
        }
        if (!playing) break;
        out[2*f] = (int16_t)clamp(left, -32768, 32767);
        out[2*f+1] = (int16_t)clamp(right, -32768, 32767);
    }
    return f;
}

int pcm_pump(struct pcm_stream *s, const struct pcm_transport *t)
{
    if (!active(s) && s->offset == s->bytes && !s->outstanding) return 0;
    long pending = t->poll(t->context);
    if (pending < 0 || pending % 4) return -1;
    s->outstanding = (size_t)pending;
    int wrote = 0;
    /* Bounded per game update. No waits, retries on subsequent updates. */
    for (unsigned attempt = 0; attempt < 5 && s->outstanding < PCM_TARGET_BYTES; ++attempt) {
        size_t budget = PCM_TARGET_BYTES - s->outstanding;
        if (s->offset == s->bytes) {
            size_t frames = budget / 4;
            if (frames > PCM_BLOCK_BYTES / 4) frames = PCM_BLOCK_BYTES / 4;
            s->offset = 0;
            s->bytes = pcm_render(s, s->block, frames) * 4;
            if (!s->bytes) break;
        }
        size_t n = s->bytes - s->offset;
        if (n > budget) n = budget;
        long accepted = t->write(t->context, (const uint8_t *)s->block + s->offset, n);
        if (accepted < 0 || (size_t)accepted > n || accepted % 4) return -1;
        if (!accepted) break;
        s->offset += (size_t)accepted;
        s->outstanding += (size_t)accepted;
        s->submitted += (uint64_t)accepted;
        wrote = 1;
        if ((size_t)accepted < n) break;
    }
    /* Force start even a single short sound; no padding submitted as data. */
    if (wrote) {
        pending = t->poll(t->context);
        if (pending < 0 || pending % 4) return -1;
        s->outstanding = (size_t)pending;
    }
    return 0;
}
