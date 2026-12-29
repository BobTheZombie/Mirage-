#include <mirage/audio.h>
#include <stdio.h>
#include <string.h>
static unsigned char in[MIRAGE_PCM_MAX_IO],out[MIRAGE_PCM_MAX_IO];
int main(void){
    unsigned long r=mirage_pcm_open(MIRAGE_PCM_PHYSICAL);
    if (!mirage_error_to_errno(r)){
        mirage_pcm_io(MIRAGE_PCM_CLOSE,0,0);
        puts("audio-smoke: physical device opened; loopback only test");
    } else puts("audio-smoke: physical playback unavailable");
    if (mirage_error_to_errno(mirage_pcm_open(MIRAGE_PCM_LOOPBACK))) return 1;
    for(unsigned i=0;i<sizeof(in);i++) in[i]=(unsigned char)(i*31u+17u);
    int ok=1;
    for(unsigned i=0;i<4;i++)
        if(mirage_pcm_io(MIRAGE_PCM_WRITE,(unsigned long)in,sizeof(in))!=sizeof(in)) ok=0;
    if(mirage_pcm_io(MIRAGE_PCM_WRITE,(unsigned long)in,sizeof(in))!=0)ok=0;
    for(unsigned i=0;i<4;i++){
        if(mirage_pcm_io(MIRAGE_PCM_READ,(unsigned long)out,sizeof(out))!=sizeof(out)
            || memcmp(in,out,sizeof(in)))ok=0;
    }
    if(mirage_pcm_io(MIRAGE_PCM_READ,(unsigned long)out,sizeof(out))!=0)ok=0;
    if(mirage_error_to_errno(mirage_pcm_io(MIRAGE_PCM_CLOSE,0,0)))ok=0;
    puts(ok?"audio-smoke: PASS (PCM loopback, not physical audio)":"audio-smoke: FAIL");
    return !ok;
}
