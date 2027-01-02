/* Supervised single-client Wi-Fi session. All keys stay in this process.
 * The kernel admits only BSSID-bound management/EAPOL/protected MPDUs.
 * No global AF_INET socket service is claimed. */
#include "wifi_session.h"
#ifdef __MIRAGE__
#include "netproto.h"
#include "wpa2.h"
#include "hostap/sha1.h"
#include <mirage/graphics.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>
#include <poll.h>
#include <time.h>
#include <termios.h>
#include <errno.h>
#include <fcntl.h>

static const uint8_t broadcast[6]={255,255,255,255,255,255},snap[6]={0xaa,0xaa,3,0,0,0};
static uint16_t rd16(const uint8_t *b){return (uint16_t)((b[0]<<8)|b[1]);}
static void wr16(uint8_t *b,uint16_t n){b[0]=n>>8;b[1]=n;}
static void wr32(uint8_t *b,uint32_t n){wr16(b,n>>16);wr16(b+2,n);}
static uint32_t rd32(const uint8_t *b){return ((uint32_t)rd16(b)<<16)|rd16(b+2);}
static unsigned sum(unsigned s,const uint8_t *p,size_t n){while(n>=2){s+=rd16(p);p+=2;n-=2;}if(n)s+=(unsigned)*p<<8;return s;}
static uint16_t checksum(unsigned s){while(s>>16)s=(s&65535)+(s>>16);return (uint16_t)~s;}
static uint64_t now(void){struct timespec t;if(clock_gettime(CLOCK_MONOTONIC,&t))return 0;return (uint64_t)t.tv_sec*1000+t.tv_nsec/1000000;}
static void pause_poll(void){struct timespec t={0,10000000};(void)nanosleep(&t,0);}
typedef struct{Wpa2 w;DhcpReply lease;uint64_t expires;uint16_t seq,id;int active;uint8_t ssid[32];size_t ssid_len;} Link;
static int hex(char c){return c>='0'&&c<='9'?c-'0':c>='a'&&c<='f'?c-'a'+10:c>='A'&&c<='F'?c-'A'+10:-1;}
static int parse_mac(const char *s,uint8_t m[6]){
    if(strlen(s)!=17)return 0;
    for(int i=0;i<6;++i){int a=hex(s[i*3]),b=hex(s[i*3+1]);if(a<0||b<0||(i<5&&s[i*3+2]!=':'))return 0;m[i]=(uint8_t)(a*16+b);}
    return !(m[0]&1);
}
static int read_peer(Link *l,const char *bssid){
    FILE *f=fopen("/proc/network","r");if(!f)return 0;char line[512];int mac=0,ssid=0;
    while(fgets(line,sizeof line,f)){
        if(!strncmp(line,"ax200_mac: ",11)&&strlen(line)>=29){line[28]=0;mac=parse_mac(line+11,l->w.mac);}
        if(!strncmp(line,"ax200_bss: ",11)&&!strncmp(line+11,bssid,17)&&line[28]==' '&&strstr(line," security=RSN ")){
            char *p=0,*q=line;while((q=strstr(q," hex="))!=0){p=q+5;q+=5;}
            if(!p)continue;
            p[strcspn(p,"\n")]=0;size_t z=strlen(p);
            if(z<2||z>64||z%2)continue;
            ssid=1;l->ssid_len=z/2;
            for(size_t j=0;j<z;j+=2){int a=hex(p[j]),b=hex(p[j+1]);if(a<0||b<0){ssid=0;break;}l->ssid[j/2]=(uint8_t)(a*16+b);}
        }
    }
    fclose(f);return mac&&ssid;
}
static int tx(const uint8_t *p,size_t n){
    unsigned long r=mirage_gfx(MIRAGE_AX200_DMA_TEST,(unsigned long)p,n,8,0,0);return !mirage_error_to_errno(r)&&r==n;
}
static int rx(uint8_t *p){
    unsigned long r=mirage_gfx(MIRAGE_AX200_DMA_TEST,(unsigned long)p,WPA_FRAME_MAX,9,0,0);
    if(mirage_error_to_errno(r)||r>WPA_FRAME_MAX)return -1;
    return (int)r;
}
static int send_frame(Link *l,const uint8_t dest[6],uint16_t type,const uint8_t *p,size_t n,int protect){
    uint8_t f[WPA_FRAME_MAX],out[WPA_FRAME_MAX];if(n>WPA_FRAME_MAX-48)return 0;
    memset(f,0,32);f[0]=8;f[1]=1;memcpy(f+4,l->w.ap,6);memcpy(f+10,l->w.mac,6);memcpy(f+16,dest,6);
    uint16_t seq=(uint16_t)(++l->seq<<4);f[22]=seq;f[23]=seq>>8;memcpy(f+24,snap,6);wr16(f+30,type);memcpy(f+32,p,n);
    if(!protect)return tx(f,n+32);
    size_t z=wpa_seal(&l->w,f,n+32,out,sizeof out);return z&&tx(out,z);
}
static int next_eapol(Link *l,uint8_t *out,size_t *size){
    uint8_t f[WPA_FRAME_MAX];uint64_t end=now()+5000;
    for(unsigned i=0;i<500&&now()<end;++i){int n=rx(f);if(n<0)return 0;
        if(n>=32&&f[0]==8&&(f[1]&0xc7)==2&&!memcmp(f+4,l->w.mac,6)&&!memcmp(f+10,l->w.ap,6)&&!memcmp(f+24,snap,6)&&rd16(f+30)==0x888e){
            if((size_t)n-32>*size)return 0;
            memcpy(out,f+32,(size_t)n-32);*size=(size_t)n-32;return 1;
        }pause_poll();
    }return 0;
}
static int handshake(Link *l,uint8_t pmk[32]){
    uint8_t m[700],out[128];size_t n=sizeof m,z=0;
    if(!next_eapol(l,m,&n)||!wpa_m2(&l->w,pmk,m,n,out,&z)||!send_frame(l,l->w.ap,0x888e,out,z,0))return 0;
    wpa_wipe(pmk,32);n=sizeof m;
    if(!next_eapol(l,m,&n)||!wpa_m4(&l->w,m,n,out,&z)||!send_frame(l,l->w.ap,0x888e,out,z,0))return 0;
    return 1;
}
static int ipv4(Link *l,const uint8_t mac[6],const uint8_t src[4],const uint8_t dst[4],int proto,const uint8_t *p,size_t n){
    uint8_t b[1500];if(n>1480)return 0;memset(b,0,20);b[0]=0x45;wr16(b+2,(uint16_t)(20+n));wr16(b+4,++l->id);b[6]=0x40;b[8]=64;b[9]=(uint8_t)proto;
    memcpy(b+12,src,4);memcpy(b+16,dst,4);wr16(b+10,checksum(sum(0,b,20)));memcpy(b+20,p,n);
    return send_frame(l,mac,0x0800,b,n+20,1);
}
static int udp(Link *l,const uint8_t mac[6],const uint8_t src[4],const uint8_t dst[4],uint16_t sport,uint16_t dport,const uint8_t *p,size_t n){
    uint8_t b[1480];if(n>1472)return 0;wr16(b,sport);wr16(b+2,dport);wr16(b+4,(uint16_t)(8+n));b[6]=b[7]=0;memcpy(b+8,p,n);
    uint16_t v=checksum(sum(sum(17+(unsigned)n+8,src,4),dst,4)+sum(0,b,n+8));wr16(b+6,v?v:65535);
    return ipv4(l,mac,src,dst,17,b,n+8);
}
static int frame(Link *l,uint8_t *out){
    uint8_t f[WPA_FRAME_MAX];int n=rx(f);if(n<=0)return n;
    if(n>=32&&!(f[1]&0x40)&&memcmp(f+24,snap,6)==0&&rd16(f+30)==0x888e)return -1; /* rekey unsupported; fail closed */
    return (int)wpa_open(&l->w,f,(size_t)n,out,WPA_FRAME_MAX);
}
typedef struct{uint8_t src[4],dst[4],proto;const uint8_t *data;size_t n;} IP;
static int parse_ip(const uint8_t *f,int n,IP *ip){
    if(n<52||memcmp(f+24,snap,6)||rd16(f+30)!=0x0800)return 0;
    const uint8_t *b=f+32;size_t h=(b[0]&15)*4,z=rd16(b+2);
    if(b[0]>>4!=4||h<20||z<h||z>(size_t)n-32||rd16(b+6)&0xbfff||checksum(sum(0,b,h)))return 0;
    memcpy(ip->src,b+12,4);memcpy(ip->dst,b+16,4);ip->proto=b[9];ip->data=b+h;ip->n=z-h;return 1;
}
static int parse_udp(IP *ip,uint16_t src,uint16_t dst,const uint8_t **p,size_t *n){
    const uint8_t *b=ip->data;size_t z=ip->n;
    if(ip->proto!=17||z<8||rd16(b)!=src||rd16(b+2)!=dst||rd16(b+4)!=z)return 0;
    if(rd16(b+6)&&checksum(sum(sum(17+(unsigned)z,ip->src,4),ip->dst,4)+sum(0,b,z)))return 0;
    *p=b+8;*n=z-8;return 1;
}
static int dhcp(Link *l){
    uint8_t b[320],f[WPA_FRAME_MAX],zero[4]={0},all[4]={255,255,255,255};uint32_t xid=0;
    if(getentropy(&xid,sizeof xid)||!xid)return 0;
    DhcpReply offer={0};
    for(int phase=0;phase<2;++phase){
        int found=0;
        for(int attempt=0;attempt<3&&!found;++attempt){
            size_t z=dhcp_request(b,sizeof b,xid,l->w.mac,phase?offer.address:0,phase?offer.server:0);
            if(!z||!udp(l,broadcast,zero,all,68,67,b,z))return 0;
            for(int j=0;j<150;++j){int n=frame(l,f);if(n<0)return 0;IP ip;const uint8_t *p;size_t sz;DhcpReply reply;
                if(parse_ip(f,n,&ip)&&parse_udp(&ip,67,68,&p,&sz)&&dhcp_reply(p,sz,xid,l->w.mac,&reply)){
                    if(phase&&reply.type==6)return 0;
                    if(!phase&&reply.type==2){offer=reply;found=1;break;}
                    if(phase&&reply.type==5&&!memcmp(offer.server,reply.server,4)&&!memcmp(offer.address,reply.address,4)&&
                       (reply.present&(DHCP_MASK|DHCP_ROUTER|DHCP_DNS))==(DHCP_MASK|DHCP_ROUTER|DHCP_DNS)){
                        uint32_t mask=rd32(reply.mask);if(!mask||((~mask)&((~mask)+1))||!rd32(reply.router)||!rd32(reply.dns))return 0;
                        l->lease=reply;l->expires=now()+(uint64_t)reply.lease*1000;found=1;break;
                    }
                }pause_poll();
            }
        }if(!found)return 0;
    }return 1;
}
static int arp_service(Link *l,const uint8_t *f,int n,ArpPacket *out){
    if(n<60||memcmp(f+24,snap,6)||rd16(f+30)!=0x0806||!arp_decode(f+32,28,out)||memcmp(out->sender_mac,f+16,6))return 0;
    if(out->opcode==1&&!memcmp(out->target_ip,l->lease.address,4)){
        ArpPacket a={.opcode=2};memcpy(a.sender_mac,l->w.mac,6);memcpy(a.sender_ip,l->lease.address,4);memcpy(a.target_mac,out->sender_mac,6);memcpy(a.target_ip,out->sender_ip,4);
        uint8_t p[28];if(arp_encode(&a,p,sizeof p))send_frame(l,a.target_mac,0x0806,p,sizeof p,1);
    }return 1;
}
static int route(Link *l,const uint8_t dst[4],uint8_t mac[6]){
    uint8_t target[4];int same=1;for(int i=0;i<4;++i)if((dst[i]&l->lease.mask[i])!=(l->lease.address[i]&l->lease.mask[i]))same=0;
    memcpy(target,same?dst:l->lease.router,4);
    ArpPacket a={.opcode=1};memcpy(a.sender_mac,l->w.mac,6);memcpy(a.sender_ip,l->lease.address,4);memcpy(a.target_ip,target,4);
    uint8_t b[28],f[WPA_FRAME_MAX];if(!arp_encode(&a,b,sizeof b))return 0;
    for(int trial=0;trial<3;++trial){if(!send_frame(l,broadcast,0x0806,b,sizeof b,1))return 0;
        for(int j=0;j<100;++j){int n=frame(l,f);if(n<0)return 0;ArpPacket r;
            if(arp_service(l,f,n,&r)&&r.opcode==2&&!memcmp(r.sender_ip,target,4)&&!memcmp(r.target_ip,l->lease.address,4)&&!memcmp(r.target_mac,l->w.mac,6)&&!(r.sender_mac[0]&1)){memcpy(mac,r.sender_mac,6);return 1;}pause_poll();
        }
    }return 0;
}
static int resolve(Link *l,const char *host,uint8_t addr[4]){
    uint16_t id,port;if(getentropy(&id,2)||getentropy(&port,2))return 0;port=(port&0x3fff)|0xc000;
    uint8_t p[512],f[WPA_FRAME_MAX],mac[6],answer[16];size_t z=dns_query(p,sizeof p,id,host,1);
    if(!z||!route(l,l->lease.dns,mac)||!udp(l,mac,l->lease.address,l->lease.dns,port,53,p,z))return 0;
    for(int i=0;i<250;++i){int n=frame(l,f);if(n<0)return 0;IP ip;const uint8_t *b;size_t sz;ArpPacket a;(void)arp_service(l,f,n,&a);
        if(parse_ip(f,n,&ip)&&!memcmp(ip.src,l->lease.dns,4)&&!memcmp(ip.dst,l->lease.address,4)&&parse_udp(&ip,53,port,&b,&sz)&&dns_answer(b,sz,id,host,1,answer)){memcpy(addr,answer,4);return 1;}pause_poll();
    }return 0;
}
static int tcp_segment_send(Link *l,const uint8_t *mac,const uint8_t dst[4],uint16_t sport,uint16_t port,uint32_t seq,uint32_t ack,uint8_t flags){
    uint8_t b[20]={0};wr16(b,sport);wr16(b+2,port);wr32(b+4,seq);wr32(b+8,ack);b[12]=0x50;b[13]=flags;wr16(b+14,4096);
    wr16(b+16,checksum(sum(sum(6+20,l->lease.address,4),dst,4)+sum(0,b,20)));return ipv4(l,mac,l->lease.address,dst,6,b,20);
}
static int tcp_probe(Link *l,const uint8_t dest[4],uint16_t port){
    uint16_t sport;uint32_t seq;if(getentropy(&sport,2)||getentropy(&seq,4))return 0;sport=(sport&0x3fff)|0xc000;
    uint8_t mac[6],f[WPA_FRAME_MAX];if(!route(l,dest,mac))return 0;
    for(int trial=0;trial<3;++trial){if(!tcp_segment_send(l,mac,dest,sport,port,seq,0,2))return 0;
        for(int j=0;j<100;++j){int n=frame(l,f);if(n<0)return 0;IP ip;TcpSegment t;ArpPacket a;(void)arp_service(l,f,n,&a);
            if(parse_ip(f,n,&ip)&&ip.proto==6&&!memcmp(ip.src,dest,4)&&!memcmp(ip.dst,l->lease.address,4)&&tcp_segment(ip.src,ip.dst,4,ip.data,ip.n,&t)&&t.source==port&&t.dest==sport&&t.ack==seq+1){
                if(t.flags&4)return 0;
                if((t.flags&0x17)==0x12&&!t.len){if(!tcp_segment_send(l,mac,dest,sport,port,seq+1,t.seq+1,16))return 0;
                    /* diagnostic connection only: close immediately with RST */
                    return tcp_segment_send(l,mac,dest,sport,port,seq+1,t.seq+1,0x14);}
            }pause_poll();
        }
    }return 0;
}
static void status(const char *s){puts(s);fflush(stdout);}
// Report the kernel's exact failure instead of hiding it behind a generic
// error in Aurora. Only print the fixed diagnostic stage token, never keys.
static void association_error(void){
    FILE *f=fopen("/proc/network","r");
    char line[512];const char prefix[]="ax200_link_stage: ";
    if(f){
        while(fgets(line,sizeof line,f)){
            if(strncmp(line,prefix,sizeof prefix-1))continue;
            char *p=line+sizeof prefix-1;size_t z=strcspn(p,"\r\n");p[z]=0;
            int safe=z>0&&z<90;
            for(size_t i=0;i<z;++i)if(!((p[i]>='a'&&p[i]<='z')||(p[i]>='0'&&p[i]<='9')||p[i]=='-'))safe=0;
            if(safe){printf("ERROR %s\n",p);fflush(stdout);fclose(f);return;}
            break;
        }
        fclose(f);
    }
    status("ERROR association failed; see /proc/network");
}
static void ip_string(const uint8_t a[4]){printf("%u.%u.%u.%u",a[0],a[1],a[2],a[3]);}
static int password(char out[65]){
    struct termios old,masked;int tty=isatty(0);if(tty){if(tcgetattr(0,&old))return 0;masked=old;masked.c_lflag&=~ECHO;if(tcsetattr(0,TCSANOW,&masked))return 0;fputs("Wi-Fi password: ",stderr);fflush(stderr);}
    size_t n=0;int good=0;for(unsigned i=0;i<66;++i){char c;ssize_t got=read(0,&c,1);if(got!=1)break;if(c=='\n'){good=n>=8&&n<=63;break;}if(c<32||c>126||n==64)break;out[n++]=c;}out[n]=0;
    if(tty){(void)tcsetattr(0,TCSANOW,&old);fputc('\n',stderr);}return good;
}
int wifi_connect(const char *bssid){
    Link l={0};uint8_t pmk[32]={0};char pass[65]={0};int rc=1;
    if(!parse_mac(bssid,l.w.ap)||!read_peer(&l,bssid)){status("ERROR select a scanned WPA2 network");goto end;}
    if(!password(pass)||getentropy(l.w.snonce,32)||pbkdf2_sha1(pass,l.ssid,l.ssid_len,4096,pmk,32)){status("ERROR password or secure RNG unavailable");goto end;}
    wpa_wipe(pass,sizeof pass);
    uint64_t packed=0;for(int i=0;i<6;++i)packed=(packed<<8)|l.w.ap[i];
    status("ASSOCIATING");
    unsigned long result=mirage_gfx(MIRAGE_AX200_DMA_TEST,packed,0,7,0,0);
    if(mirage_error_to_errno(result)){association_error();goto end;}
    l.active=1;status("AUTHENTICATING WPA2");
    if(!handshake(&l,pmk)){status("ERROR WPA2 handshake failed");goto end;}
    status("WPA2 AUTHENTICATED; DHCP");
    if(!dhcp(&l)){status("ERROR DHCP lease unavailable");goto end;}
    printf("CONNECTED ");ip_string(l.lease.address);printf(" DNS ");ip_string(l.lease.dns);printf(" GW ");ip_string(l.lease.router);printf("\n");fflush(stdout);
    /* Maintain keys and respond to ARP while the controlling pipe/TTY is
     * alive. EOF or expiry closes the link; no stale lease is published. */
    char cmd[320];size_t at=0;
    while(now()<l.expires){
        uint8_t f[WPA_FRAME_MAX];int n=frame(&l,f);if(n<0){status("ERROR link lost or rekey required");break;}ArpPacket a;(void)arp_service(&l,f,n,&a);
        struct pollfd p={.fd=0,.events=POLLIN};int v=poll(&p,1,20);if(v<0)break;
        if(v>0&&(p.revents&(POLLIN|POLLHUP|POLLERR))){
            char c;if(read(0,&c,1)!=1)break;
            if(c=='\n'){cmd[at]=0;
                if(!strcmp(cmd,"disconnect")){rc=0;break;}
                if(!strcmp(cmd,"test")){
                    uint8_t ip[4];status("TEST resolving example.com");
                    if(!resolve(&l,"example.com",ip))status("TEST DNS lookup failed");
                    else if(!tcp_probe(&l,ip,443))status("TEST DNS OK / TCP 443 failed");
                    else status("TEST DNS OK / TCP 443 verified");
                }
                if(!strncmp(cmd,"resolve ",8)){uint8_t ip[4];if(resolve(&l,cmd+8,ip)){printf("DNS ");ip_string(ip);puts("");fflush(stdout);}else status("ERROR DNS lookup failed");}
                else if(!strncmp(cmd,"tcp ",4)){char *port=strrchr(cmd+4,' ');if(port){*port++=0;char *e;long value=strtol(port,&e,10);uint8_t ip[4];if(!*e&&value>0&&value<65536&&resolve(&l,cmd+4,ip)&&tcp_probe(&l,ip,(uint16_t)value))status("TCP CONNECT VERIFIED");else status("ERROR TCP connection failed");}}
                at=0;
            }else if(at+1<sizeof cmd)cmd[at++]=c;else break;
        }
    }
end:wpa_wipe(pass,sizeof pass);wpa_wipe(pmk,sizeof pmk);if(l.active)(void)mirage_gfx(MIRAGE_AX200_DMA_TEST,0,0,3,0,0);wpa_wipe(&l,sizeof l);status("DISCONNECTED");return rc;
}
#else
int wifi_connect(const char *bssid){(void)bssid;return 1;}
#endif
