#include "netproto.h"
#include <string.h>
static uint16_t be16(const uint8_t *b){return (uint16_t)((b[0]<<8)|b[1]);}
static uint32_t be32(const uint8_t *b){return ((uint32_t)be16(b)<<16)|be16(b+2);}
static void put16(uint8_t *b,uint16_t v){b[0]=(uint8_t)(v>>8);b[1]=(uint8_t)v;}
static void put32(uint8_t *b,uint32_t v){put16(b,(uint16_t)(v>>16));put16(b+2,(uint16_t)v);}
size_t dhcp_request(uint8_t *b,size_t cap,uint32_t xid,const uint8_t mac[6],
                    const uint8_t requested[4],const uint8_t server[4]){
    if(!b||!mac||cap<300||!xid||(!requested!=!server))return 0;
    memset(b,0,300);b[0]=1;b[1]=1;b[2]=6;put32(b+4,xid);b[10]=0x80;
    memcpy(b+28,mac,6);put32(b+236,0x63825363);
    size_t n=240;b[n++]=53;b[n++]=1;b[n++]=requested?3:1;
    b[n++]=61;b[n++]=7;b[n++]=1;memcpy(b+n,mac,6);n+=6;
    if(requested){b[n++]=50;b[n++]=4;memcpy(b+n,requested,4);n+=4;b[n++]=54;b[n++]=4;memcpy(b+n,server,4);n+=4;}
    b[n++]=55;b[n++]=5;b[n++]=1;b[n++]=3;b[n++]=6;b[n++]=51;b[n++]=54;b[n]=255;
    return 300;
}
int dhcp_reply(const uint8_t *b,size_t len,uint32_t xid,const uint8_t mac[6],DhcpReply *out){
    if(!b||!mac||!out||len<241||len>65535||b[0]!=2||b[1]!=1||b[2]!=6||
       be32(b+4)!=xid||memcmp(b+28,mac,6)||be32(b+236)!=0x63825363)return 0;
    DhcpReply r={0};memcpy(r.address,b+16,4);size_t i=240;int ended=0;
    while(i<len){
        unsigned code=b[i++];if(code==0)continue;if(code==255){ended=1;break;}
        if(i==len)return 0;
        unsigned n=b[i++];if(n>len-i)return 0;const uint8_t *v=b+i;i+=n;
        unsigned flag=0;uint8_t *dest=0;
        switch(code){
        case 53:if(n!=1||r.type||!(v[0]==2||v[0]==5||v[0]==6))return 0;r.type=v[0];break;
        case 54:flag=DHCP_SERVER;dest=r.server;break;
        case 1:flag=DHCP_MASK;dest=r.mask;break;
        case 3:flag=DHCP_ROUTER;dest=r.router;break;
        case 6:flag=DHCP_DNS;dest=r.dns;break;
        case 51:if(n!=4||(r.present&DHCP_LEASE))return 0;r.lease=be32(v);r.present|=DHCP_LEASE;break;
        case 52:return 0; /* option overload unsupported, never guess */
        default:break;
        }
        if(flag){
            if(r.present&flag||n<4||n%4||((flag==DHCP_MASK||flag==DHCP_SERVER)&&n!=4))return 0;
            memcpy(dest,v,4);r.present|=flag;
        }
    }
    if(!ended||!r.type||!(r.present&DHCP_SERVER))return 0;
    if(r.type!=6&&(!(r.present&DHCP_LEASE)||!r.lease||!be32(r.address)))return 0;
    *out=r;return 1;
}
static uint8_t lower(uint8_t c){return c>='A'&&c<='Z'?(uint8_t)(c+32):c;}
/* Canonical uncompressed wire name; limited to ASCII DNS labels. */
static size_t name_wire(uint8_t out[255],const char *name){
    if(!name||!*name)return 0;
    size_t n=0;
    while(*name){
        if(n>=253)return 0;
        size_t mark=n++;unsigned count=0;
        while(*name&&*name!='.'){
            uint8_t c=(uint8_t)*name++;
            if(c<=32||c>=127||count==63||n>=254)return 0;
            out[n++]=lower(c);count++;
        }
        if(!count)return 0;
        out[mark]=(uint8_t)count;if(*name=='.')name++;
    }
    out[n++]=0;return n;
}
size_t dns_query(uint8_t *b,size_t cap,uint16_t id,const char *name,uint16_t type){
    uint8_t wire[255];size_t n=name_wire(wire,name);
    if(!b||!n||cap<16+n||(type!=1&&type!=28))return 0;
    memset(b,0,12);put16(b,id);b[2]=1;b[5]=1;memcpy(b+12,wire,n);
    put16(b+12+n,type);put16(b+14+n,1);return 16+n;
}
/* Decode to canonical wire format. Backward-only pointers eliminate
 * cycles; label and jump counts limit adversarial work. */
static int decode_name(const uint8_t *b,size_t len,size_t *offset,uint8_t out[255],size_t *written){
    size_t p=*offset,n=0,end=0;unsigned jumps=0;
    for(unsigned steps=0;steps<256;steps++){
        if(p>=len)return 0;
        unsigned c=b[p++];
        if((c&0xc0)==0xc0){
            if(p>=len||++jumps>32)return 0;
            size_t target=((size_t)(c&63)<<8)|b[p++];
            if(target<12||target>=p-2)return 0;
            if(!end)end=p;
            p=target;continue;
        }
        if(c>63||c>len-p||n+1+c>255)return 0;
        out[n++]=(uint8_t)c;
        if(!c){*offset=end?end:p;*written=n;return 1;}
        for(unsigned i=0;i<c;i++)out[n++]=lower(b[p++]);
    }
    return 0;
}
int dns_answer(const uint8_t *b,size_t len,uint16_t id,const char *name,uint16_t type,uint8_t out[16]){
    uint8_t want[255],got[255];size_t wn=name_wire(want,name),gn=0,p=12;
    if(!b||!out||!wn||len<12||len>65535||(type!=1&&type!=28)||be16(b)!=id||
       (be16(b+2)&0xfa0f)!=0x8000||be16(b+4)!=1||be16(b+6)>128)return 0;
    if(!decode_name(b,len,&p,got,&gn)||gn!=wn||memcmp(got,want,wn)||len-p<4||
       be16(b+p)!=type||be16(b+p+2)!=1)return 0;
    p+=4;unsigned answers=be16(b+6);uint8_t found[16]={0};int ok=0;
    for(unsigned j=0;j<answers;j++){
        if(!decode_name(b,len,&p,got,&gn)||len-p<10)return 0;
        unsigned t=be16(b+p),cl=be16(b+p+2),n=be16(b+p+8);p+=10;
        if(n>len-p)return 0;
        if(t==type&&cl==1&&gn==wn&&!memcmp(got,want,wn)){
            if(n!=(type==1?4u:16u))return 0;
            if(!ok){memcpy(found,b+p,n);ok=1;}
        }
        p+=n;
    }
    if(ok)memcpy(out,found,16);
    return ok;
}
size_t arp_encode(const ArpPacket *p,uint8_t *b,size_t cap){
    if(!p||!b||cap<28||(p->opcode!=1&&p->opcode!=2))return 0;
    put16(b,1);put16(b+2,0x0800);b[4]=6;b[5]=4;put16(b+6,p->opcode);
    memcpy(b+8,p->sender_mac,6);memcpy(b+14,p->sender_ip,4);
    memcpy(b+18,p->target_mac,6);memcpy(b+24,p->target_ip,4);return 28;
}
int arp_decode(const uint8_t *b,size_t len,ArpPacket *p){
    if(!b||!p||len<28||be16(b)!=1||be16(b+2)!=0x0800||b[4]!=6||b[5]!=4||
       (be16(b+6)!=1&&be16(b+6)!=2))return 0;
    p->opcode=be16(b+6);memcpy(p->sender_mac,b+8,6);memcpy(p->sender_ip,b+14,4);
    memcpy(p->target_mac,b+18,6);memcpy(p->target_ip,b+24,4);return 1;
}
static uint32_t sum(uint32_t s,const uint8_t *b,size_t n){
    for(;n>=2;n-=2,b+=2)s+=be16(b);
    if(n)s+=(uint32_t)b[0]<<8;
    return s;
}
int tcp_segment(const uint8_t *src,const uint8_t *dst,int version,const uint8_t *b,size_t len,TcpSegment *out){
    if(!src||!dst||!b||!out||len<20||len>65535||(version!=4&&version!=6))return 0;
    size_t header=(size_t)(b[12]>>4)*4;
    if(header<20||header>len||(b[12]&0x0f)||!be16(b)||!be16(b+2))return 0;
    uint32_t s=sum(sum((uint32_t)len+6,src,version==4?4:16),dst,version==4?4:16);
    s=sum(s,b,len);while(s>>16)s=(s&65535)+(s>>16);
    if(s!=65535)return 0;
    for(size_t i=20;i<header;){unsigned kind=b[i++];if(!kind)break;if(kind==1)continue;if(i>=header)return 0;unsigned n=b[i++];if(n<2||n-2>header-i)return 0;i+=n-2;}
    *out=(TcpSegment){be16(b),be16(b+2),be16(b+14),be32(b+4),be32(b+8),b[13],b+header,len-header};return 1;
}
int eapol_frame(const uint8_t *b,size_t len,uint8_t *type,const uint8_t **payload,size_t *payload_len){
    if(!b||!type||!payload||!payload_len||len<4||b[0]<1||b[0]>3||b[1]>4||be16(b+2)!=len-4)return 0;
    if((b[1]==1||b[1]==2)&&len!=4)return 0;
    *type=b[1];*payload=b+4;*payload_len=len-4;return 1;
}
int eapol_rsn_key(const uint8_t *b,size_t len,EapolKey *key){
    uint8_t kind;const uint8_t *p;size_t n;
    if(!key||!eapol_frame(b,len,&kind,&p,&n)||kind!=3||n<95||p[0]!=2||
       be16(p+93)!=n-95)return 0;
    uint64_t replay=((uint64_t)be32(p+5)<<32)|be32(p+9);
    *key=(EapolKey){be16(p+1),be16(p+3),replay,p+13,p+77,p+95,n-95};
    return 1;
}
