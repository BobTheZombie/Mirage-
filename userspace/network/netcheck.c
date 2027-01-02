#include "netproto.h"
#include "wifi_session.h"
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#ifdef __MIRAGE__
#include <mirage/graphics.h>
#include <errno.h>
#endif
#define REQUIRE(x) do {if(!(x)){fprintf(stderr,"netcheck failure at line %d\n",__LINE__);return 1;}} while(0)
static uint32_t little(const uint8_t *b){return (uint32_t)b[0]|((uint32_t)b[1]<<8)|((uint32_t)b[2]<<16)|((uint32_t)b[3]<<24);}
static int firmware(const char *path){
    FILE *f=fopen(path,"rb");if(!f){perror(path);return 1;}
    uint8_t header[88],record[8],chunk[4096];size_t total=88,count=0;
    if(fread(header,1,sizeof header,f)!=sizeof header||little(header)||little(header+4)!=0x0a4c5749)goto bad;
    for(;;){
        size_t got=fread(record,1,8,f);
        if(!got&&!ferror(f))break;
        if(got!=8||count>=4096)goto bad;
        size_t n=little(record+4);
        if(n>16*1024*1024||n>SIZE_MAX-3)goto bad;
        size_t padded=(n+3)&~(size_t)3;
        if(total>16*1024*1024-8||padded>16*1024*1024-8-total)goto bad;
        total+=8+padded;count++;
        while(padded){size_t read=padded>sizeof chunk?sizeof chunk:padded;
            if(fread(chunk,1,read,f)!=read)goto bad;
            padded-=read;
        }
    }
    if(!count)goto bad;
    if(fclose(f))return 1;
    printf("AX200 ucode: version=0x%x, %lu TLV records, %lu bytes\n",(unsigned)little(header+72),(unsigned long)count,(unsigned long)total);
    puts("Structural validation only: no firmware DMA/upload, ALIVE or radio initialization.");
    return 0;
bad:
    fclose(f);fputs("AX200 ucode invalid, truncated or outside bounds\n",stderr);return 1;
}
#ifdef __MIRAGE__
static int startup_status(void){
    FILE *f=fopen("/proc/network","rb");if(!f){perror("/proc/network");return 1;}
    char line[512];
    int found=0;
    while(fgets(line,sizeof line,f)){
        if(!strncmp(line,"ax200_",6)||!strncmp(line,"firmware_upload:",16)||!strncmp(line,"wifi_transport:",15)||!strncmp(line,"wifi_dma:",9)||!strncmp(line,"interface_link:",15)||!strncmp(line,"wpa:",4)){
            fputs(line,stdout);found=1;
        }
    }
    int error=ferror(f);
    if(fclose(f)||error||!found)return 1;
    return 0;
}
// Short, password-free hardware report suitable for a terminal screenshot.
static int queue_status(void){
    FILE *f=fopen("/proc/network","rb");if(!f){perror("/proc/network");return 1;}
    char line[512];int found=0;
    while(fgets(line,sizeof line,f)){
        static const char *const fields[]={"wifi_transport:","ax200_dma_quarantined:","ax200_start_stage:","ax200_host_commands:","ax200_host_responses:","ax200_last_registers:","ax200_host_command_last:","ax200_fault_at:","ax200_session_protection:","ax200_association_proof:","ax200_protection_api:","ax200_peer_api:","ax200_peer_stage:","ax200_queue_response:","ax200_management_response:","ax200_queue_tx_proof:","ax200_peer_queue:","ax200_link_stage:","ax200_tx_completions:","ax200_aid:","ax200_data_queue:"};
        for(size_t i=0;i<sizeof fields/sizeof fields[0];++i){
            if(!strncmp(line,fields[i],strlen(fields[i]))){fputs(line,stdout);found=1;break;}
        }
    }
    int error=ferror(f);return fclose(f)||error||!found;
}
static int dma_test(const char *path,int live){
    const size_t limit=2ul*1024*1024;
    uint8_t *data=malloc(limit+1);
    if(!data){perror("firmware buffer");return 1;}
    FILE *f=fopen(path,"rb");if(!f){perror(path);free(data);return 1;}
    size_t total=0;
    while(total<=limit){
        size_t got=fread(data+total,1,limit+1-total,f);
        total+=got;if(!got)break;
    }
    int failed=ferror(f);
    if(fclose(f)||failed||total<88||total>limit){free(data);fputs("invalid AX200 firmware size\n",stderr);return 1;}
    unsigned long result=mirage_gfx(MIRAGE_AX200_DMA_TEST,(unsigned long)data,(unsigned long)total,(unsigned long)live,0,0);
    free(data);
    int e=mirage_error_to_errno(result);
    if(e){errno=e;perror(live?"AX200 firmware startup":"AX200 candidate DMA domain");(void)startup_status();return 1;}
    if(result<42||result>510)return 1;
    if(live){
        if(live==2)printf("AX200: initialized and NVM verified through DMA-backed queues (%lu pages); NIC retained\n",result);
        else printf("AX200: ALIVE verified through DMA-backed RFH (%lu pages); NIC stopped safely\n",result);
        puts("Association, WPA and network sockets not implemented. No translated IOMMU domain.");
        (void)startup_status();
    }else{
        printf("AX200: verified %lu offline context, firmware and ring mapping pages\n",result);
        puts("Offline candidate IOVA verification only; no device DMA.");
    }
    return 0;
}
static int scan_results(void){
    FILE *f=fopen("/proc/network","rb");if(!f){perror("/proc/network");return 1;}
    char line[512];int complete=0,live=0,found=0;
    while(fgets(line,sizeof line,f)){
        if(!strcmp(line,"wifi_transport: host-command-ready\n"))live=1;
        if(!strcmp(line,"ax200_scan_stage: complete\n"))complete=1;
        if(!strncmp(line,"ax200_scan_",11)||!strncmp(line,"ax200_bss:",10)){
            fputs(line,stdout);found=1;
        }
    }
    int error=ferror(f);
    if(fclose(f)||error||!found)return 1;
    if(!complete||!live){puts("No completed live scan; displayed entries may be partial or stale.");return 1;}
    return 0;
}
static int wifi_control(int mode){
    unsigned long result=mirage_gfx(MIRAGE_AX200_DMA_TEST,0,0,(unsigned long)mode,0,0);
    int e=mirage_error_to_errno(result);
    if(e){errno=e;perror(mode==3?"AX200 stop":mode==5?"AX200 passive scan":"AX200 poll");(void)startup_status();return 1;}
    if(mode==3)puts("AX200 stopped; DMA buffers retired.");
    if(mode==5){puts("AX200 passive scan completed. Link remains unassociated.");return scan_results();}
    return startup_status();
}
static int wifi_prepare(const char *bssid){
    unsigned long packed=0;
    if(strlen(bssid)!=17)goto invalid;
    for(int i=0;i<17;++i){
        unsigned char c=(unsigned char)bssid[i];
        if(i%3==2){if(c!=':')goto invalid;continue;}
        int digit=c>='0'&&c<='9'?c-'0':c>='a'&&c<='f'?c-'a'+10:c>='A'&&c<='F'?c-'A'+10:-1;
        if(digit<0)goto invalid;
        packed=(packed<<4)|(unsigned long)digit;
    }
    if(!packed||(packed&(1ul<<40)))goto invalid;
    unsigned long result=mirage_gfx(MIRAGE_AX200_DMA_TEST,packed,0,6,0,0);
    int e=mirage_error_to_errno(result);
    if(e){errno=e;perror("AX200 peer preparation");(void)startup_status();return 1;}
    puts("Management queue admitted; TX verification, authentication and association not attempted.");
    return startup_status();
invalid:
    fputs("Expected a scanned unicast BSSID (xx:xx:xx:xx:xx:xx)\n",stderr);
    return 2;
}
static int wifi_cli(int argc,char **argv){
    const char *fw="/usr/lib/firmware/iwlwifi-cc-a0-72.ucode";
    if(argc==2&&!strcmp(argv[1],"status"))return startup_status();
    if(argc==2&&!strcmp(argv[1],"queue-status"))return queue_status();
    if(argc==2&&!strcmp(argv[1],"enable"))return dma_test(fw,2);
    if(argc==3&&!strcmp(argv[1],"enable"))return dma_test(argv[2],2);
    if(argc==2&&!strcmp(argv[1],"disable"))return wifi_control(3);
    if(argc==2&&!strcmp(argv[1],"poll"))return wifi_control(4);
    if(argc==2&&!strcmp(argv[1],"scan"))return wifi_control(5);
    if(argc==2&&!strcmp(argv[1],"results"))return scan_results();
    if(argc==3&&!strcmp(argv[1],"connect"))return wifi_connect(argv[2]);
    if(argc==3&&!strcmp(argv[1],"prepare"))return wifi_prepare(argv[2]);
    fputs("usage: mirage-wifi status|queue-status|enable [firmware]|disable|poll|scan|results|prepare BSSID|connect BSSID\n",stderr);
    return 2;
}

#endif
int main(int argc,char **argv){
#ifdef __MIRAGE__
    const char *name=strrchr(argv[0],'/');name=name?name+1:argv[0];
    if(!strcmp(name,"mirage-wifi"))return wifi_cli(argc,argv);
    if(argc==2&&!strcmp(argv[1],"--enable-wifi"))return dma_test("/usr/lib/firmware/iwlwifi-cc-a0-72.ucode",2);
    if(argc==3&&!strcmp(argv[1],"--enable-wifi"))return dma_test(argv[2],2);
    if(argc==2&&!strcmp(argv[1],"--stop-wifi"))return wifi_control(3);
    if(argc==2&&!strcmp(argv[1],"--poll-wifi"))return wifi_control(4);
    if(argc==2&&!strcmp(argv[1],"--scan-wifi"))return wifi_control(5);
    if(argc==2&&!strcmp(argv[1],"--status"))return startup_status();
    if(argc==2&&!strcmp(argv[1],"--dma-test"))return dma_test("/usr/lib/firmware/iwlwifi-cc-a0-72.ucode",0);
    if(argc==3&&!strcmp(argv[1],"--dma-test"))return dma_test(argv[2],0);
    if(argc==2&&!strcmp(argv[1],"--start-firmware"))return dma_test("/usr/lib/firmware/iwlwifi-cc-a0-72.ucode",1);
    if(argc==3&&!strcmp(argv[1],"--start-firmware"))return dma_test(argv[2],1);
#endif
    if(argc==2&&!strcmp(argv[1],"--firmware"))return firmware("/usr/lib/firmware/iwlwifi-cc-a0-72.ucode");
    if(argc==3&&!strcmp(argv[1],"--firmware"))return firmware(argv[2]);
    if(argc!=1){fputs("usage: mirage-netcheck [--firmware [file]|--dma-test [file]|--start-firmware [file]|--enable-wifi [file]|--stop-wifi|--poll-wifi|--scan-wifi|--status]\n",stderr);return 2;}
    const uint8_t mac[6]={2,1,2,3,4,5},ip[4]={10,0,0,2},router[4]={10,0,0,1};
    uint8_t buf[512],out[16];DhcpReply lease;
    REQUIRE(dhcp_request(buf,sizeof buf,0x12345678,mac,0,0)==300&&buf[242]==1);
    REQUIRE(dhcp_request(buf,sizeof buf,0x12345678,mac,ip,router)==300&&buf[242]==3);
    buf[0]=2;memcpy(buf+16,ip,4);const uint8_t opts[]={53,1,5,54,4,10,0,0,1,51,4,0,0,0,60,6,4,10,0,0,1,255};
    memcpy(buf+240,opts,sizeof opts);
    REQUIRE(dhcp_reply(buf,240+sizeof opts,0x12345678,mac,&lease)&&lease.lease==60&&lease.dns[3]==1);
    REQUIRE(!dhcp_reply(buf,240+sizeof opts,0x12345679,mac,&lease));
    REQUIRE(!dhcp_reply(buf,239+sizeof opts,0x12345678,mac,&lease));
    size_t n=dns_query(buf,sizeof buf,123,"example.test",1);REQUIRE(n);
    buf[2]=0x81;buf[3]=0x80;buf[7]=1;
    const uint8_t rr[]={0xc0,12,0,1,0,1,0,0,0,60,0,4,192,0,2,1};
    memcpy(buf+n,rr,sizeof rr);size_t end=n+sizeof rr;
    REQUIRE(dns_answer(buf,end,123,"Example.TEST",1,out)&&out[0]==192&&out[3]==1);
    REQUIRE(!dns_answer(buf,end,124,"example.test",1,out));
    REQUIRE(!dns_answer(buf,end,123,"other.test",1,out));
    REQUIRE(!dns_answer(buf,end-1,123,"example.test",1,out));
    buf[n+1]=(uint8_t)n;REQUIRE(!dns_answer(buf,end,123,"example.test",1,out)); /* self pointer */
    ArpPacket arp={.opcode=1},decoded;
    memcpy(arp.sender_mac,mac,6);memcpy(arp.sender_ip,ip,4);memcpy(arp.target_ip,router,4);
    REQUIRE(arp_encode(&arp,buf,sizeof buf)==28&&arp_decode(buf,28,&decoded)&&decoded.opcode==1&&!memcmp(decoded.target_ip,router,4));
    REQUIRE(!arp_decode(buf,27,&decoded));buf[4]=5;REQUIRE(!arp_decode(buf,28,&decoded));
    /* Valid IPv4 TCP SYN: checksum generated independently from pseudoheader. */
    uint8_t tcp[20]={0x04,0xd2,0,80,0,0,0,1,0,0,0,0,0x50,2,0x10,0,0,0,0,0};
    unsigned sum=6+20;for(int i=0;i<4;i+=2)sum+=(ip[i]<<8)+ip[i+1]+(router[i]<<8)+router[i+1];
    for(int i=0;i<20;i+=2)sum+=(tcp[i]<<8)+tcp[i+1];
    while(sum>>16)sum=(sum&65535)+(sum>>16);
    tcp[16]=(uint8_t)(~sum>>8);tcp[17]=(uint8_t)~sum;
    TcpSegment seg;REQUIRE(tcp_segment(ip,router,4,tcp,sizeof tcp,&seg)&&seg.source==1234&&seg.flags==2);
    tcp[7]^=1;REQUIRE(!tcp_segment(ip,router,4,tcp,sizeof tcp,&seg));
    uint8_t eapol[]={2,0,0,4,1,2,0,4},type=0;const uint8_t *data=0;size_t count=0;
    REQUIRE(eapol_frame(eapol,sizeof eapol,&type,&data,&count)&&type==0&&count==4);
    REQUIRE(!eapol_frame(eapol,sizeof eapol-1,&type,&data,&count));
    uint8_t keybuf[101]={2,3,0,97,2};EapolKey key;
    keybuf[4+12]=7;keybuf[4+94]=2;keybuf[99]=0xaa;keybuf[100]=0xbb;
    REQUIRE(eapol_rsn_key(keybuf,sizeof keybuf,&key)&&key.replay_counter==7&&key.key_data_length==2&&key.key_data[0]==0xaa);
    keybuf[4+94]=3;REQUIRE(!eapol_rsn_key(keybuf,sizeof keybuf,&key));
    puts("netcheck: PASS (offline ARP, DHCP, DNS, TCP checksum, EAPOL/RSN framing; no live interface or TLS)");
    return 0;
}
