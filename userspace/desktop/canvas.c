#include "canvas.h"
#include "font.h"
void canvas_rect(Canvas *c,Rect r,uint32_t color){
    r=rect_intersect(rect_intersect(r,c->bounds),c->clip);
    if(r.w<=0||r.h<=0)return;
    for(int y=r.y;y<r.y+r.h;++y){
        uint32_t *dst=c->pixels+(y-c->bounds.y)*c->bounds.w+r.x-c->bounds.x;
        for(int x=0;x<r.w;++x)dst[x]=color;
    }
}
void canvas_outline(Canvas *c,Rect r,uint32_t color){
    if(r.w<=0||r.h<=0)return;
    canvas_rect(c,(Rect){r.x,r.y,r.w,1},color);
    canvas_rect(c,(Rect){r.x,r.y+r.h-1,r.w,1},color);
    canvas_rect(c,(Rect){r.x,r.y,1,r.h},color);
    canvas_rect(c,(Rect){r.x+r.w-1,r.y,1,r.h},color);
}
void canvas_text(Canvas *c,Rect r,const char *text,uint32_t color,int scale){
    if(!text||scale<1||scale>4||r.w<8*scale||r.h<8*scale)return;
    Rect clip=c->clip;c->clip=rect_intersect(clip,r);
    int x=r.x,y=r.y;
    for(;*text&&y+8*scale<=r.y+r.h;++text){
        unsigned char ch=(unsigned char)*text;
        if(ch=='\n'){x=r.x;y+=10*scale;continue;}
        if(x+8*scale>r.x+r.w){x=r.x;y+=10*scale;if(y+8*scale>r.y+r.h)break;}
        if(ch<32||ch>126)ch='?';
        const unsigned char *glyph=desktop_font[ch-32];
        if(rect_intersect(c->clip,(Rect){x,y,8*scale,8*scale}).w>0){
            for(int row=0;row<8;++row)for(int col=0;col<8;++col)
                if(glyph[row]&(0x80u>>col))canvas_rect(c,(Rect){x+col*scale,y+row*scale,scale,scale},color);
        }
        x+=8*scale;
    }
    c->clip=clip;
}
static int chars(const char *s){int n=0;while(s[n]&&n<128)++n;return n;}
void canvas_button(Canvas *c,Rect r,const char *label,int selected){
    canvas_rect(c,r,selected?ACCENT:CARD);
    canvas_outline(c,r,selected?RGB(111,218,211):BORDER);
    int length=chars(label)*8;
    int x=r.x+(r.w-length)/2;
    if(x<r.x+3)x=r.x+3;
    canvas_text(c,(Rect){x,r.y+(r.h-8)/2,r.x+r.w-x-3,8},label,selected?DARK:TEXT,1);
}
void canvas_cursor(Canvas *c,int x,int y){
    /* High-contrast arrow, with a dark outline and a short diagonal stem. */
    static const uint16_t mask[20]={
        0x0001,0x0003,0x0007,0x000f,0x001f,0x003f,0x007f,0x00ff,0x01ff,0x03ff,
        0x07ff,0x0fff,0x003f,0x007f,0x006f,0x00c7,0x00c3,0x0181,0x0180,0x0000};
    for(int row=0;row<20;++row)for(int col=0;col<13;++col)if(mask[row]&(1u<<col)){
        int edge=col==0||row==0||row==19||!(mask[row]&(1u<<(col-1)))||
            !(mask[row]&(1u<<(col+1)))||!(mask[row-1]&(1u<<col))||!(mask[row+1]&(1u<<col));
        canvas_rect(c,(Rect){x+col,y+row,1,1},edge?RGB(3,9,13):RGB(247,253,255));
    }
}
