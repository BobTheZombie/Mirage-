/* WPA2-PSK/CCMP-128 narrow station backend. Uses imported BSD hostap HMAC
 * and PBKDF2; AES-128, RFC3394 and CCM use fixed-iteration arithmetic,
 * no secret-indexed tables. No WPA3, TKIP, enterprise, PMF or rekey. */
#include "wpa2.h"
#include "netproto.h"
#include "hostap/sha1.h"
#include <string.h>
void wpa_wipe(void *p,size_t n){volatile uint8_t *v=p;while(n--)*v++=0;}
static int equal(const uint8_t *a,const uint8_t *b,size_t n){uint8_t d=0;while(n--)d|=*a++^*b++;return d==0;}
static void put16(uint8_t *b,uint16_t v){b[0]=v>>8;b[1]=v;}
static uint8_t mul(uint8_t a,uint8_t b){uint8_t r=0;for(int i=0;i<8;++i){r^=a&(uint8_t)-(b&1);a=(a<<1)^(0x1b&(uint8_t)-(a>>7));b>>=1;}return r;}
static uint8_t rot(uint8_t a,unsigned n){return (uint8_t)((a<<n)|(a>>(8-n)));}
static uint8_t inv(uint8_t x){uint8_t a=1;for(int i=7;i>=0;--i){a=mul(a,a);if((254>>i)&1)a=mul(a,x);}return a;}
static uint8_t sb(uint8_t x){uint8_t a=inv(x);return a^rot(a,1)^rot(a,2)^rot(a,3)^rot(a,4)^0x63;}
static uint8_t isb(uint8_t x){return inv(rot(x,1)^rot(x,3)^rot(x,6)^5);}
static void keys(const uint8_t *key,uint8_t k[176]){
    memcpy(k,key,16);uint8_t rc=1;
    for(int i=16;i<176;i+=4){uint8_t t[4];memcpy(t,k+i-4,4);
        if(i%16==0){uint8_t x=t[0];t[0]=sb(t[1])^rc;t[1]=sb(t[2]);t[2]=sb(t[3]);t[3]=sb(x);rc=mul(rc,2);}
        for(int j=0;j<4;++j)k[i+j]=k[i+j-16]^t[j];
    }
}
static void add(uint8_t *s,const uint8_t *k){for(int i=0;i<16;++i)s[i]^=k[i];}
static void shift(uint8_t *s,int dec){uint8_t t[16];memcpy(t,s,16);for(int c=0;c<4;++c)for(int r=0;r<4;++r)s[4*c+r]=t[4*((c+(dec?4-r:r))%4)+r];}
static void mix(uint8_t *s,int dec){
    for(int c=0;c<4;++c){uint8_t t[4];memcpy(t,s+4*c,4);for(int i=0;i<4;++i){
        uint8_t a=t[i],b=t[(i+1)%4],d=t[(i+2)%4],e=t[(i+3)%4];
        s[4*c+i]=dec?mul(a,14)^mul(b,11)^mul(d,13)^mul(e,9):mul(a,2)^mul(b,3)^d^e;
    }}
}
static void aes(const uint8_t k[176],const uint8_t *in,uint8_t *out,int dec){
    uint8_t s[16];memcpy(s,in,16);
    if(!dec){add(s,k);for(int r=1;r<=10;++r){for(int i=0;i<16;++i)s[i]=sb(s[i]);shift(s,0);if(r!=10)mix(s,0);add(s,k+16*r);}}
    else{add(s,k+160);for(int r=9;r>=0;--r){shift(s,1);for(int i=0;i<16;++i)s[i]=isb(s[i]);add(s,k+16*r);if(r)mix(s,1);}}
    memcpy(out,s,16);wpa_wipe(s,sizeof s);
}
void wpa_aes_test(const uint8_t *k,const uint8_t *in,uint8_t *out,int dec){uint8_t rk[176];keys(k,rk);aes(rk,in,out,dec);wpa_wipe(rk,sizeof rk);}
static int unwrap(const uint8_t *key,const uint8_t *in,size_t n,uint8_t *out){
    if(n<24||n>512||n%8)return 0;
    uint8_t rk[176],a[16];keys(key,rk);memcpy(a,in,8);memcpy(out,in+8,n-8);
    size_t count=n/8-1;
    for(int j=5;j>=0;--j)for(size_t i=count;i>0;--i){
        uint64_t t=(uint64_t)j*count+i;
        for(int k=0;k<8;++k)a[7-k]^=(uint8_t)(t>>(8*k));
        memcpy(a+8,out+8*(i-1),8);aes(rk,a,a,1);memcpy(out+8*(i-1),a+8,8);
    }
    uint8_t iv[8];memset(iv,0xa6,8);int ok=equal(a,iv,8);wpa_wipe(rk,sizeof rk);wpa_wipe(a,sizeof a);if(!ok)wpa_wipe(out,n-8);return ok;
}
static const uint8_t rsn[]={48,20,1,0,0,15,172,4,1,0,0,15,172,4,1,0,0,15,172,2,0,0};
static void ptk(Wpa2 *w,const uint8_t pmk[32]){
    uint8_t data[100],digest[20];static const char label[]="Pairwise key expansion";
    size_t at=sizeof label;memcpy(data,label,at);
    const uint8_t *a=w->mac,*b=w->ap;if(memcmp(a,b,6)>0){a=w->ap;b=w->mac;}memcpy(data+at,a,6);memcpy(data+at+6,b,6);at+=12;
    a=w->anonce;b=w->snonce;if(memcmp(a,b,32)>0){a=w->snonce;b=w->anonce;}memcpy(data+at,a,32);memcpy(data+at+32,b,32);at+=64;
    for(unsigned i=0;i<3;++i){data[at]=(uint8_t)i;hmac_sha1(pmk,32,data,at+1,digest);memcpy(w->ptk+20*i,digest,i==2?8:20);}
    wpa_wipe(data,sizeof data);wpa_wipe(digest,sizeof digest);
}
static void make_key(Wpa2 *w,const uint8_t *msg,uint8_t *out,uint16_t flags,size_t data_len){
    size_t n=99+data_len;memset(out,0,n);out[0]=msg[0];out[1]=3;put16(out+2,(uint16_t)(n-4));out[4]=2;
    put16(out+5,flags);memcpy(out+9,msg+9,8);
    if(data_len){memcpy(out+17,w->snonce,32);put16(out+97,(uint16_t)data_len);memcpy(out+99,rsn,data_len);}
    uint8_t mic[20];hmac_sha1(w->ptk,16,out,n,mic);memcpy(out+81,mic,16);wpa_wipe(mic,sizeof mic);
}
int wpa_m2(Wpa2 *w,const uint8_t pmk[32],const uint8_t *msg,size_t n,uint8_t *out,size_t *len){
    EapolKey k;if(w->ready||w->derived||!eapol_rsn_key(msg,n,&k)||n!=99+k.key_data_length||k.key_info!=0x008a||k.key_length!=16)return 0;
    uint8_t zero[32]={0};if(equal(k.nonce,zero,32)||equal(w->snonce,zero,32))return 0;
    memcpy(w->anonce,k.nonce,32);w->replay=k.replay_counter;ptk(w,pmk);make_key(w,msg,out,0x010a,sizeof rsn);*len=99+sizeof rsn;w->derived=1;return 1;
}
int wpa_m4(Wpa2 *w,const uint8_t *msg,size_t n,uint8_t *out,size_t *len){
    EapolKey k;if(w->ready||!w->derived||n>611||!eapol_rsn_key(msg,n,&k)||n!=99+k.key_data_length||
       (k.key_info&0x13cf)!=0x13ca||(k.key_info&~0x13ca)||k.key_length!=16||
       k.replay_counter<=w->replay||!equal(k.nonce,w->anonce,32)||k.key_data_length<24)return 0;
    uint8_t tmp[611],mic[20],plain[504];memcpy(tmp,msg,n);memset(tmp+81,0,16);
    hmac_sha1(w->ptk,16,tmp,n,mic);int ok=equal(mic,k.mic,16);wpa_wipe(tmp,sizeof tmp);wpa_wipe(mic,sizeof mic);
    if(!ok||!unwrap(w->ptk+16,k.key_data,k.key_data_length,plain))return 0;
    size_t at=0,left=k.key_data_length-8;int found=0,rsn_ok=0;
    while(left){
        if(plain[at]==0xdd&&(left==1||plain[at+1]==0)){for(size_t i=1;i<left;++i)if(plain[at+i])goto bad;break;}
        if(left<2||plain[at+1]>left-2)goto bad;
        uint8_t id=plain[at],z=plain[at+1];uint8_t *p=plain+at+2;
        if(id==48){/* Must retain the selected CCMP/PSK and no required PMF. */
            if(z<18||p[0]!=1||p[1]!=0||memcmp(p+2,rsn+4,4))goto bad;
            size_t pc=p[6]|((size_t)p[7]<<8),a=8+4*pc;if(!pc||a+2>z)goto bad;int pair=0,akm=0;
            for(size_t i=8;i<a;i+=4)if(!memcmp(p+i,rsn+10,4))pair=1;
            size_t ac=p[a]|((size_t)p[a+1]<<8);a+=2;if(!ac||a+ac*4>z)goto bad;
            for(size_t i=a;i<a+4*ac;i+=4)if(!memcmp(p+i,rsn+16,4))akm=1;
            a+=4*ac;if(!pair||!akm||(a<z&&(z-a<2||p[a]&64)))goto bad;rsn_ok=1;
        }else if(id==221&&z==22&&!memcmp(p,"\x00\x0f\xac\x01",4)){
            if(found||!(p[4]&3)||p[5]!=0)goto bad;
            w->gtk_id=p[4]&3;memcpy(w->gtk,p+6,16);found=1;
        }
        at+=2+z;left-=2+z;
    }
    if(!found||!rsn_ok)goto bad;
    w->group_pn=0;for(int i=5;i>=0;--i)w->group_pn=(w->group_pn<<8)|msg[65+i];
    w->replay=k.replay_counter;make_key(w,msg,out,0x030a,0);*len=99;w->ready=1;wpa_wipe(plain,sizeof plain);return 1;
bad:wpa_wipe(plain,sizeof plain);wpa_wipe(w->gtk,16);return 0;
}
static void cbc(const uint8_t *rk,uint8_t mac[16],const uint8_t *b,size_t n){
    for(size_t i=0;i<n;++i)mac[i]^=b[i];
    aes(rk,mac,mac,0);
}
static void ccm(const uint8_t *key,const uint8_t *hdr,uint64_t pn,const uint8_t *input,size_t n,uint8_t *output,uint8_t tag[8],int decrypt){
    uint8_t rk[176],nonce[13]={0},b[16],m[16]={0},ctr[16],stream[16];keys(key,rk);
    memcpy(nonce+1,hdr+10,6);for(int i=0;i<6;++i)nonce[12-i]=(uint8_t)(pn>>(8*i));
    b[0]=0x59;memcpy(b+1,nonce,13);put16(b+14,(uint16_t)n);cbc(rk,m,b,16);
    memset(b,0,16);b[1]=22;b[2]=hdr[0]&0x8f;b[3]=hdr[1]&0xc7;memcpy(b+4,hdr+4,12);cbc(rk,m,b,16);
    memset(b,0,16);memcpy(b,hdr+16,6);b[6]=hdr[22]&15;cbc(rk,m,b,16);
    ctr[0]=1;memcpy(ctr+1,nonce,13);put16(ctr+14,0);aes(rk,ctr,stream,0);uint8_t s0[8];memcpy(s0,stream,8);
    for(size_t at=0;at<n;at+=16){size_t z=n-at<16?n-at:16;put16(ctr+14,(uint16_t)(at/16+1));aes(rk,ctr,stream,0);
        for(size_t i=0;i<z;++i)output[at+i]=input[at+i]^stream[i];
        cbc(rk,m,decrypt?output+at:input+at,z);
    }
    for(int i=0;i<8;++i)tag[i]=m[i]^s0[i];
    wpa_wipe(rk,sizeof rk);wpa_wipe(m,sizeof m);wpa_wipe(stream,sizeof stream);
}
size_t wpa_seal(Wpa2 *w,const uint8_t *f,size_t n,uint8_t *o,size_t cap){
    if(!w->ready||n<32||n>WPA_FRAME_MAX-16||cap<n+16||w->tx_pn>=0xffffffffffffull||f[0]!=8||f[1]!=1)return 0;
    memcpy(o,f,24);o[1]|=0x40;uint64_t pn=++w->tx_pn;uint8_t *h=o+24;h[0]=pn;h[1]=pn>>8;h[2]=0;h[3]=0x20;for(int i=0;i<4;++i)h[4+i]=(uint8_t)(pn>>(16+8*i));
    ccm(w->ptk+32,o,pn,f+24,n-24,o+32,o+n+8,0);return n+16;
}
size_t wpa_open(Wpa2 *w,const uint8_t *f,size_t n,uint8_t *o,size_t cap){
    if(!w->ready||n<48||n>WPA_FRAME_MAX||cap<n-16||f[0]!=8||(f[1]&0xc7)!=0x42||memcmp(f+10,w->ap,6)||f[26]!=0||(f[27]&0x3f)!=0x20)return 0;
    int group=f[4]&1;uint8_t slot=f[27]>>6;if(group?slot!=w->gtk_id:slot!=0||memcmp(f+4,w->mac,6))return 0;
    uint64_t pn=(uint64_t)f[24]|((uint64_t)f[25]<<8);for(int i=0;i<4;++i)pn|=(uint64_t)f[28+i]<<(16+i*8);
    uint64_t *last=group?&w->group_pn:&w->rx_pn;if(pn<=*last)return 0;
    memcpy(o,f,24);uint8_t tag[8];ccm(group?w->gtk:w->ptk+32,f,pn,f+32,n-40,o+24,tag,1);
    if(!equal(tag,f+n-8,8)){wpa_wipe(o,n-16);return 0;}
    *last=pn;o[1]&=~0x40;return n-16;
}
