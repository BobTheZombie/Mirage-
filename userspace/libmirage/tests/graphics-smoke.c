/* Real system/pinned memory + CPU command retirement + optional framebuffer
 * presentation. Never claims an AMD GPU command or DMA engine executed. */
#include <mirage/graphics.h>
#include <stdio.h>
#include <errno.h>
#include <string.h>
#include <stdlib.h>
#define N 9000ul
static unsigned char input[N], output[N];
static int check(unsigned long result,const char *label) {
    int e=mirage_error_to_errno(result);
    if(e){errno=e;perror(label);return 0;}
    return 1;
}
static int destroy(unsigned long h){
    return check(mirage_gfx(MIRAGE_GFX_DESTROY,h,0,0,0,0),"destroy");
}
static int draw(struct mirage_gfx_info info){
    if(info.width<32||info.height<32){fputs("display unavailable\n",stderr);return 1;}
    unsigned w=info.width<256?(unsigned)info.width:256;
    unsigned h=info.height<144?(unsigned)info.height:144;
    unsigned long len=(unsigned long)w*h*4;
    unsigned char *pixels=malloc(len);
    if(!pixels){perror("malloc");return 1;}
    for(unsigned y=0;y<h;y++)for(unsigned x=0;x<w;x++){
        unsigned long i=((unsigned long)y*w+x)*4;
        pixels[i]=(unsigned char)(255*x/w);
        pixels[i+1]=(unsigned char)(255*y/h);
        pixels[i+2]=((x/16+y/16)&1)?255:24;
        pixels[i+3]=0;
    }
    unsigned long buf=mirage_gfx(MIRAGE_GFX_CREATE,len,MIRAGE_GFX_SYSTEM,0,0,0);
    if(!check(buf,"display buffer")){free(pixels);return 1;}
    unsigned long r=mirage_gfx(MIRAGE_GFX_UPLOAD,buf,0,(unsigned long)pixels,len,0);
    free(pixels);
    int ok=check(r,"pixel upload")&&r==len;
    if(ok)ok=check(mirage_gfx(MIRAGE_GFX_PRESENT,buf,0,
        mirage_gfx_pair((uint32_t)(info.width-w),0),mirage_gfx_pair(w,h),0),"present");
    if(!destroy(buf))ok=0;
    if(ok)puts("graphics-smoke: framebuffer tile presented (upper right)");
    return !ok;
}
int main(int argc,char **argv){
    int display=argc==2&&!strcmp(argv[1],"--display");
    if(argc>1&&!display){fputs("usage: graphics-smoke [--display]\n",stderr);return 2;}
    struct mirage_gfx_info info={0};
    if(!check(mirage_gfx(MIRAGE_GFX_INFO,(unsigned long)&info,0,0,0,0),"graphics info"))return 1;
    printf("graphics-smoke: display=%lux%lu pitch=%lu bpp=%lu\n",
        (unsigned long)info.width,(unsigned long)info.height,(unsigned long)info.pitch,(unsigned long)info.bits_per_pixel);
    unsigned long a=mirage_gfx(MIRAGE_GFX_CREATE,N,MIRAGE_GFX_SYSTEM,0,0,0);
    if(!check(a,"system allocation"))return 1;
    unsigned long b=mirage_gfx(MIRAGE_GFX_CREATE,N,MIRAGE_GFX_PINNED,0,0,0);
    if(!check(b,"pinned DMA staging allocation")){destroy(a);return 1;}
    int ok=1;
    unsigned long r=mirage_gfx(MIRAGE_GFX_DOWNLOAD,b,0,(unsigned long)output,N,0);
    if(!check(r,"zeroed pinned read")||r!=N){ok=0;goto done;}
    for(unsigned long i=0;i<N;i++)if(output[i]){fputs("pinned allocation not zeroed\n",stderr);ok=0;goto done;}
    for(unsigned long i=0;i<N;i++)input[i]=(unsigned char)((i*29+17)&255);
    r=mirage_gfx(MIRAGE_GFX_UPLOAD,a,0,(unsigned long)input,N,0);
    if(!check(r,"upload")||r!=N){ok=0;goto done;}
    struct mirage_gfx_command batch[2]={
        {MIRAGE_GFX_FILL,b,0,0,0,N,0xa5,0},
        {MIRAGE_GFX_COPY,b,a,23,7,8193,0,0},
    };
    unsigned long fence=mirage_gfx(MIRAGE_GFX_SUBMIT,(unsigned long)batch,2,0,0,0);
    if(!check(fence,"submit")||!fence){ok=0;goto done;}
    r=mirage_gfx(MIRAGE_GFX_DOWNLOAD,b,0,(unsigned long)output,N,0);
    if(!check(r,"download")||r!=N){ok=0;goto done;}
    for(unsigned long i=0;i<N;i++){
        unsigned char expected=(i>=23&&i<23+8193)?input[i-23+7]:0xa5;
        if(output[i]!=expected){printf("mismatch at %lu\n",i);ok=0;goto done;}
    }
    /* Reject a malformed second record BEFORE executing the first fill. */
    batch[0].value=0x77;
    batch[1].dst_offset=N;
    r=mirage_gfx(MIRAGE_GFX_SUBMIT,(unsigned long)batch,2,0,0,0);
    if(!mirage_error_to_errno(r)){fputs("invalid batch accepted\n",stderr);ok=0;goto done;}
    r=mirage_gfx(MIRAGE_GFX_DOWNLOAD,b,0,(unsigned long)output,1,0);
    if(!check(r,"verify rejected batch")||output[0]!=0xa5){ok=0;goto done;}
    printf("graphics-smoke: CPU-copy fence=%lu, cross-page pinned staging verified\n",fence);
done:
    if(!destroy(b))ok=0;
    if(!destroy(a))ok=0;
    if(!mirage_error_to_errno(mirage_gfx(MIRAGE_GFX_DESTROY,a,0,0,0,0)))ok=0;
    if(!ok){fputs("graphics-smoke: FAIL\n",stderr);return 1;}
    if(display&&draw(info))return 1;
    puts("graphics-smoke: PASS (hardware acceleration disabled)");
    return 0;
}
