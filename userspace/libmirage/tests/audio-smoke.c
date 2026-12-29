#include <mirage/audio.h>
#include <stdio.h>
#include <string.h>
#include <stdint.h>
#include <time.h>
static unsigned char in[MIRAGE_PCM_MAX_IO],out[MIRAGE_PCM_MAX_IO];
static uint64_t milliseconds(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC,&t)) return 0;
    return (uint64_t)t.tv_sec*1000+(uint64_t)t.tv_nsec/1000000;
}
static void pause_poll(void) {
    struct timespec d={0,2000000}; nanosleep(&d,0);
}
static int physical(void) {
    unsigned long r=mirage_pcm_open(MIRAGE_PCM_PHYSICAL);
    if(mirage_error_to_errno(r)){printf("audio-smoke: HDA open failed errno=%d; see /proc/audio\n",mirage_error_to_errno(r));return 1;}
    puts("audio-smoke: HDA route opened; playing 1-second low-amplitude test tone");
    uint64_t start=milliseconds();
    uint32_t frame=0,phase=0;
    const uint32_t frames=48000;
    int ok=1;
    while(frame<frames){
        uint32_t count=frames-frame;if(count>1024)count=1024;
        for(uint32_t i=0;i<count;i++){
            // 440 Hz triangle test signal, 6% full scale, short fade in/out.
            phase=(phase+440)%48000;
            int32_t tri=phase<24000?(int32_t)phase*2-24000:72000-(int32_t)phase*2;
            uint32_t f=frame+i,env=f<480?f:frames-f<480?frames-f:480;
            int16_t sample=(int16_t)(tri*2000/24000*(int32_t)env/480);
            uint16_t v=(uint16_t)sample;
            in[4*i]=(unsigned char)v;in[4*i+1]=(unsigned char)(v>>8);
            in[4*i+2]=in[4*i];in[4*i+3]=in[4*i+1];
        }
        unsigned long pos=0,n=count*4;
        for(unsigned retries=0;pos<n&&retries<5000;retries++){
            r=mirage_pcm_io(MIRAGE_PCM_WRITE,(unsigned long)(in+pos),n-pos);
            if(mirage_error_to_errno(r)||r>n-pos||r%4||milliseconds()-start>10000){ok=0;break;}
            pos+=r;if(!r)pause_poll();
        }
        if(!ok||pos!=n){ok=0;break;}frame+=count;
    }
    if(ok){
        int drained=0;
        for(unsigned i=0;i<5000;i++){
            r=mirage_pcm_io(MIRAGE_PCM_DRAIN,0,0);
            if(mirage_error_to_errno(r)||milliseconds()-start>10000){ok=0;break;}
            if(!r){drained=1;break;}
            pause_poll();
        }
        if(!drained)ok=0;
    }
    if(mirage_error_to_errno(mirage_pcm_io(MIRAGE_PCM_CLOSE,0,0)))ok=0;
    puts(ok?"audio-smoke: PASS (physical PCM link retirement; confirm audible tone)":"audio-smoke: FAIL (physical playback; see /proc/audio)");
    return !ok;
}
int main(int argc,char **argv){
    if(argc==2&&!strcmp(argv[1],"--physical"))return physical();
    if(argc!=1){puts("usage: audio-smoke [--physical]");return 2;}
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
