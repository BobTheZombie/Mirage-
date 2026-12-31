#include "wayland.h"
#include <string.h>
enum { O_NONE,O_DISPLAY,O_REGISTRY,O_COMPOSITOR,O_FACTORY,O_SURFACE,O_REGION,O_BUFFER,O_CALLBACK,O_XDG_BASE,O_XDG_SURFACE,O_TOPLEVEL,O_OUTPUT,O_SEAT,O_POINTER };
uint32_t wl_u32(const uint8_t *p){return (uint32_t)p[0]|(uint32_t)p[1]<<8|(uint32_t)p[2]<<16|(uint32_t)p[3]<<24;}
void wl_put32(uint8_t *p,uint32_t n){p[0]=(uint8_t)n;p[1]=(uint8_t)(n>>8);p[2]=(uint8_t)(n>>16);p[3]=(uint8_t)(n>>24);}
size_t wl_message(uint8_t *out,size_t cap,uint32_t obj,uint16_t op,const uint32_t *words,size_t count){
    if(!obj||count>(65535u-8)/4||cap<8+4*count)return 0;
    size_t n=8+count*4;
    wl_put32(out,obj);wl_put32(out+4,(uint32_t)n<<16|op);
    for(size_t i=0;i<count;++i)wl_put32(out+8+i*4,words[i]);
    return n;
}
size_t wl_bind(uint8_t *out,size_t cap,uint32_t reg,uint32_t global,const char *name,uint32_t id){
    size_t n=strlen(name)+1,pad=(n+3)&~(size_t)3,total=24+pad;
    if(n>128||cap<total||!id)return 0;
    memset(out,0,total);wl_put32(out,reg);wl_put32(out+4,(uint32_t)total<<16);
    wl_put32(out+8,global);wl_put32(out+12,(uint32_t)n);memcpy(out+16,name,n);
    wl_put32(out+16+pad,1);wl_put32(out+20+pad,id);return total;
}
void wl_init(WlCore *w){memset(w,0,sizeof *w);w->type[1]=O_DISPLAY;}
static int fail(WlCore *w){w->failed=1;return -1;}
static int add(WlCore *w,uint32_t id,unsigned type){
    if(id<2||id>=WL_OBJ_MAX||w->type[id])return fail(w);
    w->type[id]=(uint8_t)type;return 0;
}
static int event(WlCore *w,uint32_t obj,uint16_t op,const uint32_t *args,size_t count){
    size_t n=wl_message(w->tx+w->tx_len,sizeof w->tx-w->tx_len,obj,op,args,count);
    if(!n)return fail(w);
    w->tx_len+=n;return 0;
}
static int remove_id(WlCore *w,uint32_t id){w->type[id]=O_NONE;return event(w,1,1,&id,1);}
static int global(WlCore *w,uint32_t registry,uint32_t id,const char *name){
    size_t n=strlen(name)+1,pad=(n+3)&~(size_t)3,total=20+pad;
    if(total>sizeof w->tx-w->tx_len)return fail(w);
    uint8_t *out=w->tx+w->tx_len;memset(out,0,total);
    wl_put32(out,registry);wl_put32(out+4,(uint32_t)total<<16);wl_put32(out+8,id);
    wl_put32(out+12,(uint32_t)n);memcpy(out+16,name,n);wl_put32(out+16+pad,1);
    w->tx_len+=total;return 0;
}
void wl_output_size(WlCore *w,unsigned width,unsigned height){
    if(width&&height&&width<=32768&&height<=32768){w->output_width=width;w->output_height=height;}
}
static int output_info(WlCore *w,uint32_t id){
    /* geometry(x,y,physical mm unknown,subpixel unknown,make,model,transform).
     * Unknown physical dimensions and refresh are represented as zero. */
    uint8_t body[56]={0};
    const char make[]="Mirage",model[]="Firmware";
    size_t off=20;
    wl_put32(body+off,sizeof make);off+=4;memcpy(body+off,make,sizeof make);off+=8;
    wl_put32(body+off,sizeof model);off+=4;memcpy(body+off,model,sizeof model);off+=12;
    off+=4;
    size_t total=8+off;
    if(total>sizeof w->tx-w->tx_len)return fail(w);
    uint8_t *out=w->tx+w->tx_len;wl_put32(out,id);wl_put32(out+4,(uint32_t)total<<16);
    memcpy(out+8,body,off);w->tx_len+=total;
    uint32_t mode[]={3,w->output_width,w->output_height,0};
    if(event(w,id,1,mode,4))return -1;
    if(w->fw&&w->surface)return event(w,w->surface,0,&id,1);
    return 0;
}
static uint32_t serial(WlCore *w){if(++w->serial==0)++w->serial;return w->serial;}
int wl_pointer_update(WlCore *w,int inside,int32_t x,int32_t y,unsigned buttons,uint32_t ms){
    if(w->failed)return -1;
    if(!w->pointer||!w->surface||!w->fw){w->pointer_focused=0;w->pointer_buttons=0;return 0;}
    buttons&=7;
    if(!w->pointer_focused){
        if(!inside||buttons)return 0; /* do not inherit a click from another surface */
        uint32_t a[]={serial(w),w->surface,(uint32_t)x,(uint32_t)y};
        w->pointer_serial=a[0];
        if(event(w,w->pointer,0,a,4))return -1;
        w->pointer_focused=1;w->pointer_x=x;w->pointer_y=y;
    }
    if(inside||w->pointer_buttons){
        if(x!=w->pointer_x||y!=w->pointer_y){
            uint32_t a[]={ms,(uint32_t)x,(uint32_t)y};if(event(w,w->pointer,2,a,3))return -1;
            w->pointer_x=x;w->pointer_y=y;
        }
        unsigned changes=buttons^w->pointer_buttons;
        for(unsigned i=0;i<3;++i)if(changes&(1u<<i)){
            /* Linux input-event BTN_LEFT/RIGHT/MIDDLE values in Wayland ABI. */
            uint32_t a[]={serial(w),ms,0x110u+i,(buttons>>i)&1};
            if(event(w,w->pointer,3,a,4))return -1;
        }
        w->pointer_buttons=buttons;
    }
    if(!inside&&!w->pointer_buttons){
        uint32_t a[]={serial(w),w->surface};
        if(event(w,w->pointer,1,a,2))return -1;
        w->pointer_focused=0;
    }
    return 0;
}
int wl_toplevel_configure(WlCore *w,unsigned width,unsigned height,unsigned state){
    if(w->failed||!w->toplevel||!w->xdg_surface)return -1;
    uint32_t a[7]={width,height,0};size_t n=3;
    /* state bit 0=maximized, bit 1=fullscreen, bit 2=resizing, bit 3=activated */
    for(unsigned i=0;i<4;++i)if(state&(1u<<i)){a[n++]=i+1;a[2]+=4;}
    if(w->configure_count==8)return fail(w);
    w->configure=serial(w);w->configure_queue[w->configure_count++]=w->configure;w->have_state=state;
    return event(w,w->toplevel,0,a,n)||event(w,w->xdg_surface,0,&w->configure,1)?-1:0;
}
int wl_toplevel_close(WlCore *w){return w->toplevel?event(w,w->toplevel,1,0,0):0;}

static int request(WlCore *w,uint32_t id,uint16_t op,const uint8_t *p,size_t n){
    if(!id||id>=WL_OBJ_MAX||!w->type[id])return fail(w);
    uint32_t a=n>=4?wl_u32(p):0;
    switch(w->type[id]){
    case O_DISPLAY:
        if(n!=4)return fail(w);
        if(op==0){if(add(w,a,O_CALLBACK))return -1;uint32_t serial=++w->serial;
            if(event(w,a,0,&serial,1))return -1;
            return remove_id(w,a);
        }
        if(op==1){if(add(w,a,O_REGISTRY))return -1;
            if(global(w,a,1,"wl_compositor")||global(w,a,2,"mirage_buffer_factory_v1")||global(w,a,3,"xdg_wm_base")||global(w,a,5,"wl_seat"))return -1;
            return w->output_width?global(w,a,4,"wl_output"):0;}
        break;
    case O_REGISTRY:{
        if(op||n<20)return fail(w);
        uint32_t len=wl_u32(p+4);if(!len||len>128)return fail(w);
        size_t pad=(len+3)&~(size_t)3;if(n!=16+pad||p[8+len-1]!=0)return fail(w);
        const char *name=a==1?"wl_compositor":a==2?"mirage_buffer_factory_v1":a==3?"xdg_wm_base":a==4&&w->output_width?"wl_output":a==5?"wl_seat":0;
        if(!name||strlen(name)+1!=len||memcmp(p+8,name,len)||wl_u32(p+8+pad)!=1)return fail(w);
        uint32_t object=wl_u32(p+12+pad);
        if(a==4){if(w->output||add(w,object,O_OUTPUT))return fail(w);w->output=object;return output_info(w,object);}
        if(a==5){if(w->seat||add(w,object,O_SEAT))return fail(w);w->seat=object;uint32_t caps=1;return event(w,object,0,&caps,1);}
        return add(w,object,a==1?O_COMPOSITOR:a==2?O_FACTORY:O_XDG_BASE);
    }
    case O_COMPOSITOR:
        if(n!=4)return fail(w);
        if(op==0&&!w->surface){if(add(w,a,O_SURFACE))return -1;w->surface=a;return 0;}
        if(op==1)return add(w,a,O_REGION);
        break;
    case O_FACTORY:{
        /* create_buffer(new_id, width, height, array of native XRGB8888).
         * No GPU/physical addresses accepted. Copy before admitting object. */
        if(op!=0||n<16||w->buffer_id)return fail(w);
        uint32_t width=wl_u32(p+4),height=wl_u32(p+8),bytes=wl_u32(p+12);
        if(!width||!height||width>96||height>96||bytes!=width*height*4||n!=16+bytes)return fail(w);
        if(add(w,a,O_BUFFER))return -1;
        for(unsigned i=0;i<width*height;++i)w->buffer[i]=wl_u32(p+16+i*4)&0xffffffu;
        w->bw=width;w->bh=height;w->buffer_id=a;return 0;
    }
    case O_OUTPUT:break; /* version 1 has no release request */
    case O_SEAT:
        if(op==0&&n==4&&!w->pointer){if(add(w,a,O_POINTER))return -1;w->pointer=a;return 0;}
        break;
    case O_POINTER:
        /* The shell owns the visible cursor; no cursor surface role yet. */
        if(op==0&&n==16&&wl_u32(p+4)==0)return 0;
        break;
    case O_REGION:
        if(op==0&&!n)return remove_id(w,id);
        /* Region geometry validated; opacity/input hints not used by the
         * single-surface demonstration (rectangular pointer input). */
        if((op==1||op==2)&&n==16)return 0;
        break;
    case O_BUFFER:
        if(op==0&&!n){
            if(w->attach_set&&w->pending==id)w->pending=0;
            w->buffer_id=w->bw=w->bh=0;return remove_id(w,id);
        }
        break;
    case O_XDG_BASE:
        if(op==0&&!n&&!w->xdg_surface)return remove_id(w,id);
        if(op==2&&n==8&&w->surface&&wl_u32(p+4)==w->surface&&!w->xdg_surface){
            if(add(w,a,O_XDG_SURFACE))return -1;
            w->xdg_surface=a;return 0;
        }
        if(op==3&&n==4)return 0; /* pong: server does not send pings yet */
        break;
    case O_XDG_SURFACE:
        if(op==0&&!n&&!w->toplevel){w->xdg_surface=w->configure=w->configured=w->configure_count=0;return remove_id(w,id);}
        if(op==1&&n==4&&!w->toplevel){
            if(add(w,a,O_TOPLEVEL))return -1;
            w->toplevel=a;return 0;
        }
        if(op==3&&n==16&&(int32_t)wl_u32(p+8)>0&&(int32_t)wl_u32(p+12)>0)return 0;
        if(op==4&&n==4){
            for(unsigned i=0;i<w->configure_count;++i)if(w->configure_queue[i]==a){
                unsigned remaining=w->configure_count-i-1;
                memmove(w->configure_queue,w->configure_queue+i+1,remaining*sizeof(uint32_t));
                w->configure_count=remaining;w->configured=1;return 0;
            }
            return fail(w);
        }
        break;
    case O_TOPLEVEL:
        if(op==0&&!n){w->toplevel=w->configure=w->configured=w->configure_count=0;w->fw=w->fh=0;w->dirty=1;return remove_id(w,id);}
        /* Title/app_id strings: validate the wire format. This fixed trusted
         * demo uses WM-owned labels, never untrusted strings as executable paths. */
        if((op==2||op==3)&&n>=8&&a>0&&a<=256&&n==4+((a+3)&~3u)&&p[4+a-1]==0){
            char *dst=op==2?w->title:w->app_id;memcpy(dst,p+4,a);return 0;
        }
        if(op==1&&n==4&&!a)return 0; /* only one toplevel, no parent */
        if((op==7||op==8)&&n==8&&(int32_t)a>=0&&(int32_t)wl_u32(p+4)>=0){
            int32_t width=(int32_t)a,height=(int32_t)wl_u32(p+4);
            if(op==7){if((width&&width<w->min_width)||(height&&height<w->min_height))return fail(w);w->max_width=width;w->max_height=height;}
            else{if((w->max_width&&width>w->max_width)||(w->max_height&&height>w->max_height))return fail(w);w->min_width=width;w->min_height=height;}
            return 0;
        }
        if((op==9||op==10||op==13)&&n==0){w->want_state=op==9?1:op==13?16:0;w->state_dirty=1;return 0;}
        if(op==11&&n==4&&(!a||a==w->output)){w->want_state=2;w->state_dirty=1;return 0;}
        if(op==12&&n==0){w->want_state=0;w->state_dirty=1;return 0;}
        break;
    case O_SURFACE:
        switch(op){
        case 0:
            if(n||w->xdg_surface)return fail(w);
            for(unsigned i=0;i<w->callbacks;++i)if(remove_id(w,w->callback[i]))return -1;
            w->callbacks=w->ready_callbacks=w->surface=w->fw=w->fh=w->pending=w->attach_set=0;
            w->dirty=1;return remove_id(w,id);
        case 1:
            if(n!=12||(a&&(a!=w->buffer_id||w->type[a]!=O_BUFFER))||wl_u32(p+4)||wl_u32(p+8))return fail(w);
            w->pending=a;w->attach_set=1;return 0;
        case 2: return n==16?0:fail(w);
        case 3:
            if(n!=4||w->callbacks==8||add(w,a,O_CALLBACK))return fail(w);
            w->callback[w->callbacks++]=a;return 0;
        case 4: case 5: return n==4&&(!a||(a<WL_OBJ_MAX&&w->type[a]==O_REGION))?0:fail(w);
        case 6:
            if(n)return fail(w);
            if(w->xdg_surface){
                if(!w->toplevel)return fail(w);
                if(!w->configured){
                    if(w->attach_set&&w->pending)return fail(w);
                    if(!w->configure){
                        if(wl_toplevel_configure(w,0,0,0))return -1;
                    }
                }
            }
            if(w->attach_set){
                unsigned mapped=w->fw!=0;
                if(w->pending){
                    if(w->pending!=w->buffer_id)return fail(w);
                    memcpy(w->frame,w->buffer,(size_t)w->bw*w->bh*4);
                    w->fw=w->bw;w->fh=w->bh;
                    if(event(w,w->pending,0,0,0))return -1;
                }else w->fw=w->fh=0;
                if(w->output&&mapped!=(w->fw!=0)){
                    if(event(w,w->surface,w->fw?0:1,&w->output,1))return -1;
                }
                w->attach_set=0;w->dirty=1;
            }
            w->ready_callbacks=w->callbacks;
            return 0;
        }
        break;
    default:break;
    }
    return fail(w);
}
int wl_feed(WlCore *w,const void *data,size_t n){
    if(w->failed)return -1;
    const uint8_t *src=data;
    while(n){
        size_t room=sizeof w->rx-w->rx_len,part=n<room?n:room;
        if(!part)return fail(w);
        memcpy(w->rx+w->rx_len,src,part);w->rx_len+=part;src+=part;n-=part;
        size_t off=0;
        while(w->rx_len-off>=8){
            const uint8_t *p=w->rx+off;uint32_t header=wl_u32(p+4);size_t size=header>>16;
            if(size<8||(size&3)||size>sizeof w->rx)return fail(w);
            if(size>w->rx_len-off)break;
            if(request(w,wl_u32(p),(uint16_t)header,p+8,size-8))return -1;
            off+=size;
        }
        if(off){memmove(w->rx,w->rx+off,w->rx_len-off);w->rx_len-=off;}
    }
    return 0;
}
void wl_consume(WlCore *w,size_t n){
    if(n>w->tx_len)n=w->tx_len;
    memmove(w->tx,w->tx+n,w->tx_len-n);w->tx_len-=n;
}
int wl_presented(WlCore *w,uint32_t ms){
    if(w->failed)return -1;
    for(unsigned i=0;i<w->ready_callbacks;++i){
        if(event(w,w->callback[i],0,&ms,1)||remove_id(w,w->callback[i]))return -1;
    }
    if(w->ready_callbacks){
        memmove(w->callback,w->callback+w->ready_callbacks,(w->callbacks-w->ready_callbacks)*sizeof w->callback[0]);
        w->callbacks-=w->ready_callbacks;w->ready_callbacks=0;
    }
    return 0;
}
