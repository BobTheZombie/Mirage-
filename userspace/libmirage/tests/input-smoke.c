#include <mirage/input.h>
#include <stdio.h>
#include <time.h>
#include <string.h>
static int mouse_smoke(void){
    puts("input-smoke --mouse: move both axes; click/release left and right; Escape aborts (30s)");
    fflush(stdout);
    if(mirage_error_to_errno(mirage_input(MIRAGE_INPUT_GRAB,0,0)))return 1;
    struct timespec start,now;clock_gettime(CLOCK_MONOTONIC,&start);
    unsigned down=0,up=0,previous=0;int x=0,y=0,ok=0;
    do {
        struct mirage_key_event ev[32];
        unsigned long n=mirage_input(MIRAGE_INPUT_READ,(unsigned long)ev,32);
        if(mirage_error_to_errno(n)||n>32)break;
        for(unsigned long i=0;i<n;i++){
            if(ev[i].type==MIRAGE_INPUT_RESYNC){down=up=previous=0;x=y=0;continue;}
            if(ev[i].type==MIRAGE_INPUT_KEY&&ev[i].code==1&&ev[i].value)goto done;
            if(ev[i].type!=MIRAGE_INPUT_MOUSE)continue;
            unsigned buttons=ev[i].code&7;
            int dx=mirage_mouse_dx(&ev[i]),dy=mirage_mouse_dy(&ev[i]);
            if((dx&&!x)||(dy&&!y)||buttons!=previous)
                printf("mouse dx=%d dy=%d buttons=%x\n",dx,dy,buttons);
            x|=(dx!=0);y|=(dy!=0);
            down|=buttons&~previous;
            up|=previous&~buttons&down;
            previous=buttons;
            if(x&&y&&(up&(MIRAGE_MOUSE_LEFT|MIRAGE_MOUSE_RIGHT))==(MIRAGE_MOUSE_LEFT|MIRAGE_MOUSE_RIGHT)){ok=1;goto done;}
        }
        struct timespec delay={0,10000000};nanosleep(&delay,0);
        clock_gettime(CLOCK_MONOTONIC,&now);
    }while(now.tv_sec-start.tv_sec<30);
done:
    mirage_input(MIRAGE_INPUT_RELEASE,0,0);
    puts(ok?"input-smoke: PASS (physical mouse axes and left/right press/release)":"input-smoke: FAIL (incomplete mouse motion/button pairs)");
    return !ok;
}
int main(int argc,char **argv){
    if(argc==2&&!strcmp(argv[1],"--mouse"))return mouse_smoke();
    puts("input-smoke: press and release A; Escape exits; timeout 15 seconds");
    fflush(stdout);
    if(mirage_error_to_errno(mirage_input(MIRAGE_INPUT_GRAB,0,0)))return 1;
    struct timespec start,now; clock_gettime(CLOCK_MONOTONIC,&start);
    int down=0,up=0;
    do {
        struct mirage_key_event ev[16];
        unsigned long n=mirage_input(MIRAGE_INPUT_READ,(unsigned long)ev,16);
        if(mirage_error_to_errno(n)||n>16) break;
        for(unsigned long i=0;i<n;i++){
            printf("type=%u code=%x value=%d\n",(unsigned)ev[i].type,(unsigned)ev[i].code,ev[i].value);
            if(ev[i].type==MIRAGE_INPUT_RESYNC){down=up=0;continue;}
            if(ev[i].type==MIRAGE_INPUT_KEY&&ev[i].code==0x261){
                if(ev[i].value)down=1;else if(down)up=1;
            }
            if(ev[i].type==MIRAGE_INPUT_KEY&&ev[i].code==1&&ev[i].value)goto done;
        }
        struct timespec delay={0,10000000};nanosleep(&delay,0);
        clock_gettime(CLOCK_MONOTONIC,&now);
    }while(now.tv_sec-start.tv_sec<15 && !up);
done:
    mirage_input(MIRAGE_INPUT_RELEASE,0,0);
    puts(up?"input-smoke: PASS (stable A press/release)":"input-smoke: FAIL (no matching pair)");
    return !up;
}
