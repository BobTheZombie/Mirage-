#include "canvas.h"
#include "fonts.h"
DesktopStyle desktop_style={0,0,1};
uint32_t canvas_accent(void){static const uint32_t accents[]={RGB(120,220,232),RGB(183,158,255),RGB(250,163,132),RGB(132,226,173)};return accents[desktop_style.accent%4];}
static int min(int a,int b){return a<b?a:b;}
static int max(int a,int b){return a>b?a:b;}
static uint32_t blend(uint32_t dst,uint32_t src,unsigned alpha){
    if(alpha>=255)return src&0xffffffu;
    if(!alpha)return dst;
    unsigned ia=255-alpha;
    unsigned rb=((dst&0xff00ff)*ia+(src&0xff00ff)*alpha);
    unsigned g=((dst&0x00ff00)*ia+(src&0x00ff00)*alpha);
    /* Each component's sum fits 16 bits; /256 approximation with rounding. */
    return ((rb+0x800080u)>>8&0xff00ffu)|((g+0x008000u)>>8&0xff00u);
}
static Rect clipped(Canvas *c,Rect r){return rect_intersect(rect_intersect(r,c->bounds),c->clip);}
static uint32_t *pixel(Canvas *c,int x,int y){return c->pixels+(y-c->bounds.y)*c->bounds.w+x-c->bounds.x;}
/* x86-64 baseline SSE2, no AVX or kernel SIMD state assumptions beyond
 * the existing native userspace ABI. Exact same /256 RGB rounding. */
#if defined(__SSE2__) && (defined(__GNUC__) || defined(__clang__))
typedef unsigned char Bytes8 __attribute__((vector_size(8)));
typedef unsigned short Words8 __attribute__((vector_size(16)));
static void alpha_pair(uint32_t *dst,uint32_t color,unsigned a){
    Bytes8 bytes,source;uint32_t colors[2]={color&0xffffffu,color&0xffffffu};
    __builtin_memcpy(&bytes,dst,8);__builtin_memcpy(&source,colors,8);
    Words8 d=__builtin_convertvector(bytes,Words8),s=__builtin_convertvector(source,Words8);
    Words8 v=(d*(unsigned short)(255-a)+s*(unsigned short)a+(unsigned short)128)>>8;
    Bytes8 result=__builtin_convertvector(v,Bytes8);
    const Bytes8 mask={255,255,255,0,255,255,255,0};
    result &= mask;__builtin_memcpy(dst,&result,8);
}
#endif
void canvas_alpha(Canvas *c,Rect r,uint32_t color,unsigned a){
    r=clipped(c,r);if(r.w<=0||r.h<=0||!a)return;
    for(int y=r.y;y<r.y+r.h;++y){
        uint32_t *dst=pixel(c,r.x,y);
        if(a>=255)for(int x=0;x<r.w;++x)dst[x]=color&0xffffffu;
        else {
            int x=0;
#if defined(__SSE2__) && (defined(__GNUC__) || defined(__clang__))
            for(;x+1<r.w;x+=2)alpha_pair(dst+x,color,a);
#endif
            for(;x<r.w;++x)dst[x]=blend(dst[x],color,a);
        }
    }
}
void canvas_rect(Canvas *c,Rect r,uint32_t color){canvas_alpha(c,r,color,255);}
void canvas_outline(Canvas *c,Rect r,uint32_t color){
    if(r.w<=0||r.h<=0)return;
    canvas_rect(c,(Rect){r.x,r.y,r.w,1},color);canvas_rect(c,(Rect){r.x,r.y+r.h-1,r.w,1},color);
    canvas_rect(c,(Rect){r.x,r.y,1,r.h},color);canvas_rect(c,(Rect){r.x+r.w-1,r.y,1,r.h},color);
}
void canvas_round(Canvas *c,Rect r,int radius,uint32_t color,unsigned a){
    if(r.w<=0||r.h<=0)return;
    radius=min(radius,min(r.w,r.h)/2);
    if(radius<=0){canvas_alpha(c,r,color,a);return;}
    Rect q=clipped(c,r);
    if(q.w<=0||q.h<=0)return;
    for(int y=q.y;y<q.y+q.h;++y){
        int ry=y-r.y,dy=ry<radius?radius-ry:ry>=r.h-radius?ry-(r.h-radius-1):0;
        if(!dy){canvas_alpha(c,(Rect){q.x,y,q.w,1},color,a);continue;}
        /* The middle of each row is a span; supersample only corner pixels. */
        canvas_alpha(c,(Rect){r.x+radius,y,r.w-2*radius,1},color,a);
        for(int side=0;side<2;++side){
            int start=side?r.x+r.w-radius:r.x,end=start+radius;
            start=max(start,q.x);end=min(end,q.x+q.w);
            for(int x=start;x<end;++x){
                int cx=side?r.x+r.w-radius:r.x+radius;
                int cy=ry<radius?r.y+radius:r.y+r.h-radius;
                unsigned n=0;
                for(int sy=1;sy<8;sy+=2)for(int sx=1;sx<8;sx+=2){
                    int dx=(x-cx)*8+sx,yy=(y-cy)*8+sy;
                    if(dx*dx+yy*yy<=radius*radius*64)++n;
                }
                uint32_t *p=pixel(c,x,y);*p=blend(*p,color,a*n/16);
            }
        }
    }
}
void canvas_shadow(Canvas *c,Rect r,int radius){
    for(int n=12;n>0;n-=3)canvas_round(c,(Rect){r.x-n,r.y+4-n,r.w+2*n,r.h+2*n},radius+n,0,16+(unsigned)(12-n)*2);
}
/* A clipped, deterministic glass material: soft backdrop transmission,
 * cool tint, a thin specular edge. No sampling outside the damage strip. */
void canvas_glass(Canvas *c,Rect r,int radius,uint32_t tint,unsigned opacity){
    canvas_round(c,r,radius,RGB(190,218,250),desktop_style.glass?106:160);
    Rect inner={r.x+1,r.y+1,r.w-2,r.h-2};
    canvas_round(c,inner,max(0,radius-1),tint,desktop_style.glass?opacity:255);
    if(r.w>radius*2+4)canvas_alpha(c,(Rect){r.x+radius,r.y+1,r.w-2*radius,1},RGB(224,239,255),desktop_style.glass?95:30);
}
static const Font *font_for(int scale){return scale==3?&hero_font:scale==2?&large_font:&ui_font;}
static int width(const Font *f,const char *s){int n=0;for(;*s&&*s!='\n';++s){unsigned ch=(unsigned char)*s;n+=f->glyph[(ch>=32&&ch<=126?ch:'?')-32].advance;}return n;}
int canvas_text_width(const char *s,int scale){return width(font_for(scale),s);}
static void glyph(Canvas *c,const Font *f,const Glyph *g,int x,int baseline,uint32_t color){
    if(!g->w||!g->h)return;
    Rect r={x+g->left,baseline+g->top,g->w,g->h},q=clipped(c,r);
    if(!q.w||!q.h)return;
    unsigned idx=0;
    for(unsigned i=0;i<g->length;++i){
        unsigned code=f->rle[g->offset+i],len=(code>>4)+1,a=(code&15)*17;
        if(a)for(unsigned n=0;n<len;++n){
            unsigned pos=idx+n;int px=r.x+(int)(pos%g->w),py=r.y+(int)(pos/g->w);
            if(rect_has(q,px,py)){uint32_t *p=pixel(c,px,py);*p=blend(*p,color,a);}
        }
        idx+=len;
    }
}
static void text(Canvas *c,Rect r,const char *s,uint32_t color,const Font *f){
    if(!s||r.w<=0||r.h<=0)return;
    Rect prev=c->clip;c->clip=rect_intersect(prev,r);
    int x=r.x,y=r.y;
    for(;*s&&y<r.y+r.h;++s){
        unsigned ch=(unsigned char)*s;if(ch=='\n'){x=r.x;y+=f->line;continue;}
        const Glyph *g=&f->glyph[(ch>=32&&ch<=126?ch:'?')-32];
        if(x+g->advance>r.x+r.w){x=r.x;y+=f->line;if(y>=r.y+r.h||g->advance>r.w)break;}
        glyph(c,f,g,x,y+f->ascent,color);x+=g->advance;
    }
    c->clip=prev;
}
void canvas_text(Canvas *c,Rect r,const char *s,uint32_t color,int scale){text(c,r,s,color,font_for(scale));}
void canvas_mono(Canvas *c,Rect r,const char *s,uint32_t color){text(c,r,s,color,&mono_font);}
void canvas_button(Canvas *c,Rect r,const char *label,int selected){
    canvas_round(c,r,8,selected?ACCENT:CARD,selected?255:222);
    if(!selected&&r.w>16)canvas_alpha(c,(Rect){r.x+8,r.y+1,r.w-16,1},RGB(201,220,250),45);
    int x=r.x+(r.w-canvas_text_width(label,1))/2;if(x<r.x+5)x=r.x+5;
    canvas_text(c,(Rect){x,r.y+(r.h-18)/2,r.x+r.w-x-4,18},label,selected?DARK:TEXT,1);
}
void canvas_cursor(Canvas *c,int x,int y){
    static const uint16_t mask[20]={1,3,7,15,31,63,127,255,511,1023,2047,4095,63,127,111,199,195,385,384,0};
    for(int row=0;row<20;++row)for(int col=0;col<13;++col)if(mask[row]&(1u<<col)){
        int edge=col==0||row==0||row==19||!(mask[row]&(1u<<(col-1)))||!(mask[row]&(1u<<(col+1)))||!(mask[row-1]&(1u<<col))||!(mask[row+1]&(1u<<col));
        canvas_rect(c,(Rect){x+col,y+row,1,1},edge?RGB(3,9,13):RGB(247,253,255));
    }
}
static Rect unit(Rect r,int x,int y,int w,int h){return (Rect){r.x+x*r.w/32,r.y+y*r.h/32,max(1,w*r.w/32),max(1,h*r.h/32)};}
void canvas_icon(Canvas *c,Rect r,enum Icon icon){
    static const uint32_t colors[]={RGB(72,190,177),RGB(246,179,87),RGB(127,150,252),RGB(232,113,103),RGB(197,125,150),RGB(121,219,208),RGB(120,155,249),RGB(178,146,244),RGB(139,162,194),RGB(112,203,233),RGB(149,200,151),RGB(156,173,206)};
    uint32_t bg=colors[icon>=0&&icon<=ICON_SETTINGS?icon:ICON_FILE];
    int rad=max(2,r.w/5);
    canvas_round(c,r,rad,blend(bg,RGB(10,17,40),84),255);
    Rect inner={r.x+1,r.y+1,r.w-2,r.h-2},old=c->clip;
    /* Rounded gradient tile with a single consistent highlight. */
    for(int y=0;y<inner.h;++y){
        c->clip=rect_intersect(old,(Rect){inner.x,inner.y+y,inner.w,1});
        unsigned a=(unsigned)(y*92/max(1,inner.h-1));
        uint32_t color=blend(blend(bg,RGB(255,255,255),36),RGB(8,18,43),a);
        canvas_round(c,inner,max(1,rad-1),color,255);
    }
    c->clip=old;
    uint32_t ink=RGB(22,32,48),white=RGB(247,249,252);
    if(icon==ICON_FOLDER){canvas_round(c,unit(r,5,10,22,17),3,ink,220);canvas_round(c,unit(r,5,6,13,8),2,ink,220);canvas_round(c,unit(r,6,13,20,12),2,white,185);}
    else if(icon==ICON_TERMINAL){canvas_round(c,unit(r,4,6,24,20),3,ink,255);for(int i=0;i<5;++i){canvas_rect(c,unit(r,9+i,10+i,2,2),white);canvas_rect(c,unit(r,13-i,14+i,2,2),white);}canvas_rect(c,unit(r,17,19,7,2),white);}
    else if(icon==ICON_SYSTEM){for(int i=0;i<4;++i){int h=7+(i*5)%16;canvas_round(c,unit(r,5+i*6,26-h,4,h),1,ink,255);}}
    else if(icon==ICON_POWER){canvas_round(c,unit(r,7,7,18,20),rad,ink,255);canvas_round(c,unit(r,10,10,12,14),rad/2,bg,255);canvas_rect(c,unit(r,12,4,8,9),bg);canvas_round(c,unit(r,14,5,4,12),1,ink,255);}
    else if(icon==ICON_APPS){for(int y=0;y<2;++y)for(int x=0;x<2;++x)canvas_round(c,unit(r,6+x*11,6+y*11,9,9),2,ink,255);}
    else if(icon==ICON_DOOM){canvas_round(c,unit(r,6,11,20,14),3,ink,255);canvas_rect(c,unit(r,10,14,3,8),white);canvas_rect(c,unit(r,7,16,9,3),white);canvas_round(c,unit(r,20,15,4,4),2,white,255);}
    else if(icon==ICON_WALLPAPER){canvas_round(c,unit(r,5,6,22,20),2,ink,255);canvas_round(c,unit(r,18,9,5,5),3,white,255);for(int i=0;i<9;++i)canvas_rect(c,unit(r,7+i,23-i,16-i,1),bg);}
    else if(icon==ICON_WAYLAND){canvas_round(c,unit(r,5,5,22,18),2,ink,255);canvas_round(c,unit(r,8,8,16,12),2,white,220);canvas_rect(c,unit(r,14,23,4,4),ink);canvas_rect(c,unit(r,10,27,12,2),ink);}
    else if(icon==ICON_SETTINGS){
        for(int j=0;j<3;++j){
            int y=7+j*8, knob= j==1?21:11;
            canvas_round(c,unit(r,5,y,22,3),2,ink,230);
            canvas_round(c,unit(r,knob-3,y-2,7,7),3,white,255);
        }
    }
    else if(icon==ICON_SOUND){
        canvas_round(c,unit(r,5,12,8,9),2,ink,255);
        for(int i=0;i<8;++i)canvas_rect(c,unit(r,12+i,12-i/2,1,9+i),ink);
        canvas_round(c,unit(r,22,8,3,17),2,ink,255);
        canvas_round(c,unit(r,27,5,2,23),1,ink,255);
    }
    else if(icon==ICON_NETWORK){
        for(int n=0;n<3;++n){
            int size=26-n*8;int x=(32-size)/2,y=5+n*5;
            canvas_round(c,unit(r,x,y,size,4),2,ink,255);
        }
        canvas_round(c,unit(r,13,22,6,6),3,ink,255);
    }
    else {canvas_round(c,unit(r,8,5,16,23),2,white,255);for(int i=0;i<3;++i)canvas_rect(c,unit(r,11,13+i*4,10,1),ink);}
}
void canvas_wallpaper(Canvas *c,int width,int height,unsigned theme){
    /* Original luminous, softly layered aurora. Integer color fields are
     * reproducible across partial repaint and bounded strip modes. */
    static const uint32_t palette[3][4]={
        {RGB(9,15,37),RGB(32,139,165),RGB(96,65,190),RGB(78,171,215)},
        {RGB(22,15,39),RGB(173,70,130),RGB(75,85,182),RGB(250,125,126)},
        {RGB(10,26,34),RGB(37,139,110),RGB(29,81,135),RGB(96,191,149)}};
    const uint32_t *p=palette[theme%3];Rect r=clipped(c,(Rect){0,0,width,height});
    if(!r.w||!r.h)return;
    for(int y=r.y;y<r.y+r.h;++y){
        int py=y*256/height;uint32_t *dst=pixel(c,r.x,y);
        for(int x=r.x;x<r.x+r.w;++x){
            int px=x*256/width;
            int dx=px-43,dy=py-55;int a=max(0,218-(dx*dx+dy*dy)/90);
            dx=px-193;dy=py-177;int b=max(0,218-(dx*dx+dy*dy)/95);
            int ridge=112+(px-128)*(px-128)/200-px/5;
            int distance=py-ridge;int light=max(0,78-distance*distance/32);
            uint32_t col=blend(blend(p[0],p[1],(unsigned)a),p[2],(unsigned)b);
            dst[x-r.x]=blend(col,p[3],(unsigned)light);
        }
    }
}
void canvas_image(Canvas *c,Rect r,const uint32_t *p,int w,int h,int alpha){
    if(!p||w<=0||h<=0||r.w<=0||r.h<=0)return;
    Rect q=clipped(c,r);
    for(int y=q.y;y<q.y+q.h;++y)for(int x=q.x;x<q.x+q.w;++x){
        uint32_t v=p[(y-r.y)*h/r.h*w+(x-r.x)*w/r.w],*dst=pixel(c,x,y);
        *dst=blend(*dst,v,alpha?(v>>24):255);
    }
}
