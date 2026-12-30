/* Mirage sound_module_t implementation. Effects only; no MIDI/music backend. */
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <mirage/audio.h>
#include "i_sound.h"
#include "w_wad.h"
#include "pcm_mixer.h"

#define CACHE_SLOTS 256
#define CACHE_LIMIT (8u * 1024u * 1024u)
struct cached_sound {
    int lump;
    uint8_t *storage;
    struct pcm_sample sample;
};
static struct cached_sound cache[CACHE_SLOTS];
static unsigned cache_count, ready_count, rejected_count;
static size_t cache_bytes;
static struct pcm_stream stream;
static boolean prefix;
static int opened, close_registered, pcm_error;

static long pcm_result(unsigned long r)
{
    int e = mirage_error_to_errno(r);
    if (e) { pcm_error = e; return -1; }
    return (long)r;
}
static long poll_pcm(void *ctx)
{
    (void)ctx;
    return pcm_result(mirage_pcm_io(MIRAGE_PCM_DRAIN, 0, 0));
}
static long write_pcm(void *ctx, const void *p, size_t n)
{
    (void)ctx;
    return pcm_result(mirage_pcm_io(MIRAGE_PCM_WRITE, (unsigned long)p, n));
}
static const struct pcm_transport transport = {poll_pcm, write_pcm, NULL};

static void shutdown(void)
{
    if (opened) {
        printf("DOOM audio: %lu PCM bytes accepted before close\n",
               (unsigned long)stream.submitted);
        opened = 0;
        if (pcm_result(mirage_pcm_io(MIRAGE_PCM_CLOSE, 0, 0)) < 0)
            fprintf(stderr, "DOOM audio: PCM close failed (%d)\n", pcm_error);
    }
    for (unsigned i = 0; i < cache_count; ++i) free(cache[i].storage);
    memset(cache, 0, sizeof(cache));
    memset(&stream, 0, sizeof(stream));
    cache_count = ready_count = rejected_count = 0;
    cache_bytes = 0;
}
static boolean init(boolean use_prefix)
{
    if (opened) return true;
    prefix = use_prefix;
    if (pcm_result(mirage_pcm_open(MIRAGE_PCM_PHYSICAL)) < 0) {
        fprintf(stderr, "DOOM audio: HDA PCM open failed (%d); effects disabled. See /proc/audio\n", pcm_error);
        return false;
    }
    opened = 1;
    if (!close_registered) {
        if (atexit(shutdown) != 0) { shutdown(); return false; }
        close_registered = 1;
    }
    snd_samplerate = PCM_RATE;
    puts("DOOM audio: native HDA PCM open (48000 Hz, stereo S16LE)");
    return true;
}
static int lump_number(sfxinfo_t *sfx)
{
    /* Linked effects reuse the actual sound lump. */
    if (sfx->link) sfx = sfx->link;
    char name[9] = {0};
    unsigned pos = 0;
    if (prefix) { name[0] = 'D'; name[1] = 'S'; pos = 2; }
    for (unsigned i = 0; pos < 8 && sfx->name[i]; ++i)
        name[pos++] = sfx->name[i];
    return W_CheckNumForName(name);
}
static const struct pcm_sample *load_sample(int lump)
{
    if (lump < 0 || (unsigned)lump >= numlumps) return NULL;
    for (unsigned i = 0; i < cache_count; ++i)
        if (cache[i].lump == lump)
            return cache[i].storage ? &cache[i].sample : NULL;
    if (cache_count == CACHE_SLOTS) return NULL;
    struct cached_sound *entry = &cache[cache_count++];
    entry->lump = lump;
    lumpinfo_t *info = &lumpinfo[lump];
    size_t limit = CACHE_LIMIT;
    if (snd_cachesize > 0 && (size_t)snd_cachesize < limit)
        limit = (size_t)snd_cachesize;
    if (!info->wad_file || info->size < 8 || info->position < 0 ||
        (unsigned)info->position > info->wad_file->length ||
        (unsigned)info->size > info->wad_file->length - (unsigned)info->position ||
        (unsigned)info->size > PCM_SAMPLE_LIMIT ||
        cache_bytes > limit || (size_t)info->size > limit - cache_bytes)
        goto rejected;
    size_t size = (size_t)info->size;
    uint8_t *raw = malloc(size);
    if (!raw) goto rejected;
    if (W_Read(info->wad_file, (unsigned)info->position, raw, size) != size ||
        !pcm_parse_sample(raw, size, &entry->sample)) {
        free(raw);
        goto rejected;
    }
    entry->storage = raw;
    cache_bytes += size;
    ++ready_count;
    return &entry->sample;
rejected:
    ++rejected_count;
    return NULL;
}
static void cache_sounds(sfxinfo_t *sounds, int count)
{
    if (!opened) return;
    for (int i = 1; i < count; ++i)
        (void)load_sample(lump_number(&sounds[i]));
    printf("DOOM audio: %u effects cached (%lu bytes), %u rejected\n",
           ready_count, (unsigned long)cache_bytes, rejected_count);
}
static void update(void)
{
    if (!opened) return;
    pcm_error = 0;
    if (pcm_pump(&stream, &transport) < 0) {
        if (!pcm_error) pcm_error = EIO;
        fprintf(stderr, "DOOM audio: stream failed (%d); effects disabled. See /proc/audio\n", pcm_error);
        shutdown();
    }
}
static void params(int c, int vol, int sep)
{
    if (opened) pcm_params(&stream, c, vol, sep);
}
static int start(sfxinfo_t *sfx, int c, int vol, int sep)
{
    if (!opened || c < 0 || c >= PCM_VOICES) return -1;
    pcm_stop(&stream, c);
    /* Usual sounds were precached before gameplay. Avoid QFS I/O if a
     * precache admission limit was reached; never evict a playing sample. */
    int lump = sfx->lumpnum;
    if (lump < 0) lump = lump_number(sfx);
    for (unsigned i = 0; i < cache_count; ++i)
        if (cache[i].lump == lump && cache[i].storage)
            return pcm_start(&stream, c, cache[i].sample, vol, sep);
    return -1;
}
static void stop(int c) { pcm_stop(&stream, c); }
static boolean playing(int c) { return opened && pcm_playing(&stream, c); }

static snddevice_t devices[] = {SNDDEVICE_SB, SNDDEVICE_PAS, SNDDEVICE_GUS,
    SNDDEVICE_WAVEBLASTER, SNDDEVICE_SOUNDCANVAS, SNDDEVICE_AWE32};
sound_module_t mirage_sound_module = {
    devices, sizeof(devices) / sizeof(devices[0]), init, shutdown,
    lump_number, update, params, start, stop, playing, cache_sounds
};
