/* Local address and service metadata; no DNS or socket operations. */
#include <arpa/inet.h>
#include <netdb.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <strings.h>
#include <ctype.h>
#include <errno.h>
const struct in6_addr in6addr_any=IN6ADDR_ANY_INIT,in6addr_loopback=IN6ADDR_LOOPBACK_INIT;
uint16_t htons(uint16_t x){return __builtin_bswap16(x);}
uint16_t ntohs(uint16_t x){return htons(x);}
uint32_t htonl(uint32_t x){return __builtin_bswap32(x);}
uint32_t ntohl(uint32_t x){return htonl(x);}
static int v4(const char *s,unsigned char *out){
    for(int i=0;i<4;i++){
        unsigned n=0,k=0;
        while(*s>='0'&&*s<='9'){
            if(++k>3)return 0;
            n=n*10+(unsigned)(*s++-'0');
        }
        if(!k||n>255)return 0;
        out[i]=(unsigned char)n;
        if(i!=3){if(*s++!='.')return 0;}else if(*s)return 0;
    }
    return 1;
}
static int hex(char c){
    if(c>='0'&&c<='9')return c-'0';
    c=(char)tolower((unsigned char)c);
    return c>='a'&&c<='f'?c-'a'+10:-1;
}
static int v6(const char *s,unsigned char *out){
    unsigned used=0;int gap=-1;
    if(*s==':'){if(s[1]!=':')return 0;gap=0;s+=2;}
    while(*s){
        if(used>=16)return 0;
        const char *p=s;unsigned n=0,k=0;int digit;
        while((digit=hex(*s))>=0){
            if(++k>4)return 0;
            n=(n<<4)|(unsigned)digit;++s;
        }
        if(*s=='.'){
            if(used>12||!v4(p,out+used))return 0;
            used+=4;break;
        }
        if(!k)return 0;
        out[used++]=(unsigned char)(n>>8);out[used++]=(unsigned char)n;
        if(!*s)break;
        if(*s++!=':')return 0;
        if(*s==':'){if(gap>=0)return 0;gap=(int)used;++s;}
        else if(!*s)return 0;
    }
    if(gap>=0){
        if(used>=16)return 0;
        unsigned g=(unsigned)gap,fill=16-used;
        memmove(out+g+fill,out+g,used-g);memset(out+g,0,fill);
    }else if(used!=16)return 0;
    return 1;
}
int inet_pton(int af,const char *s,void *dst){
    unsigned char b[16];
    if(af!=AF_INET&&af!=AF_INET6){errno=EAFNOSUPPORT;return -1;}
    if(!(af==AF_INET?v4(s,b):v6(s,b)))return 0;
    memcpy(dst,b,af==AF_INET?4:16);return 1;
}
const char *inet_ntop(int af,const void *src,char *dst,socklen_t size){
    const unsigned char *p=src;char b[INET6_ADDRSTRLEN];int n;
    if(af==AF_INET)n=snprintf(b,sizeof b,"%u.%u.%u.%u",(unsigned)p[0],(unsigned)p[1],(unsigned)p[2],(unsigned)p[3]);
    else if(af==AF_INET6){
        /* Valid uncompressed IPv6 presentation; round-trips through pton. */
        unsigned w[8];for(int i=0;i<8;i++)w[i]=((unsigned)p[i*2]<<8)|p[i*2+1];
        n=snprintf(b,sizeof b,"%x:%x:%x:%x:%x:%x:%x:%x",w[0],w[1],w[2],w[3],w[4],w[5],w[6],w[7]);
    }else{errno=EAFNOSUPPORT;return 0;}
    if(n<0)return 0;
    if((unsigned)n>=size){errno=ENOSPC;return 0;}
    memcpy(dst,b,(size_t)n+1);return dst;
}
int h_errno;
static struct hostent host;
static char host_name[256],host_alias_storage[1024];
static char *host_alias[33],*host_addrs[2];
static _Alignas(4) unsigned char host_address[16];
static char *token(char **cursor){
    char *p=*cursor;
    while(isspace((unsigned char)*p))++p;
    if(!*p||*p=='#'){*cursor=p;return 0;}
    char *start=p;
    while(*p&&*p!='#'&&!isspace((unsigned char)*p))++p;
    if(*p=='#')*p=0;
    else if(*p)*p++=0;
    *cursor=p;return start;
}
static struct hostent *make_host(const char *name,int af,const unsigned char *addr,char *aliases){
    size_t n=strlen(name);
    if(n>=sizeof host_name){h_errno=NO_RECOVERY;return 0;}
    memcpy(host_name,name,n+1);
    unsigned count=0;size_t used=0;char *a;
    while(aliases&&(a=token(&aliases))!=0&&count<32){
        size_t len=strlen(a)+1;if(len>sizeof host_alias_storage-used)break;
        host_alias[count++]=host_alias_storage+used;
        memcpy(host_alias_storage+used,a,len);used+=len;
    }
    host_alias[count]=0;
    int len=af==AF_INET?4:16;
    memcpy(host_address,addr,(size_t)len);host_addrs[0]=(char*)host_address;host_addrs[1]=0;
    host=(struct hostent){host_name,host_alias,af,len,host_addrs};
    h_errno=0;return &host;
}
static struct hostent *find_host(const char *name,const void *address,int family){
    FILE *f=fopen("/etc/hosts","r");
    if(f){
        char *line=0;size_t cap=0;
        while(getline(&line,&cap,f)>=0){
            char *p=line,*ip=token(&p),*canonical=token(&p);unsigned char b[16];
            if(!ip||!canonical)continue;
            int af=strchr(ip,':')?AF_INET6:AF_INET;
            if(family!=AF_UNSPEC&&family!=af)continue;
            if(inet_pton(af,ip,b)!=1)continue;
            int match=address?!memcmp(address,b,af==AF_INET?4:16):!strcasecmp(name,canonical);
            if(!match&&!address){
                /* Scan a copy so the original aliases remain available. */
                char *copy=strdup(p);
                if(!copy){free(line);fclose(f);h_errno=TRY_AGAIN;return 0;}
                char *q=copy,*a;
                while((a=token(&q)))if(!strcasecmp(name,a)){match=1;break;}
                free(copy);
            }
            if(match){struct hostent *r=make_host(canonical,af,b,p);free(line);fclose(f);return r;}
        }
        int failed=ferror(f);free(line);fclose(f);
        if(failed){h_errno=TRY_AGAIN;return 0;}
    }else if(errno!=ENOENT){h_errno=TRY_AGAIN;return 0;}
    unsigned char loop[16]={0};int af=family==AF_INET6?AF_INET6:AF_INET;
    if(af==AF_INET){loop[0]=127;loop[3]=1;}else loop[15]=1;
    if(address?!memcmp(address,loop,af==AF_INET?4:16):!strcasecmp(name,"localhost"))
        return make_host("localhost",af,loop,0);
    h_errno=HOST_NOT_FOUND;return 0;
}
struct hostent *gethostbyname2(const char *name,int af){
    if(!name||!*name){h_errno=HOST_NOT_FOUND;return 0;}
    if(af!=AF_INET&&af!=AF_INET6&&af!=AF_UNSPEC){h_errno=NO_RECOVERY;return 0;}
    unsigned char b[16];
    if((af==AF_INET||af==AF_UNSPEC)&&inet_pton(AF_INET,name,b)==1)return make_host(name,AF_INET,b,0);
    if((af==AF_INET6||af==AF_UNSPEC)&&inet_pton(AF_INET6,name,b)==1)return make_host(name,AF_INET6,b,0);
    return find_host(name,0,af);
}
/* Legacy gethostbyname accepts numeric IPv6 too for Gnulib's fallback. */
struct hostent *gethostbyname(const char *name){return gethostbyname2(name,AF_UNSPEC);}
struct hostent *gethostbyaddr(const void *addr,socklen_t len,int af){
    if(!addr||!((af==AF_INET&&len==4)||(af==AF_INET6&&len==16))){h_errno=NO_RECOVERY;return 0;}
    return find_host(0,addr,af);
}
static struct servent service;
static char svc_name[128],svc_proto[32],svc_storage[1024];
static char *svc_alias[33];
static struct servent *find_service(const char *name,int port,const char *proto){
    FILE *f=fopen("/etc/services","r");if(!f)return 0;
    char *line=0;size_t cap=0;
    while(getline(&line,&cap,f)>=0){
        char *p=line,*canonical=token(&p),*number=token(&p);
        if(!canonical||!number)continue;
        char *slash=strchr(number,'/');if(!slash)continue;
        *slash++=0;if(!*slash||(proto&&strcmp(proto,slash)))continue;
        unsigned n=0;char *q=number;
        while(*q>='0'&&*q<='9'){n=n*10+(unsigned)(*q++-'0');if(n>65535)break;}
        if(q==number||*q||n>65535)continue;
        if(!name&&port!=(int)htons((uint16_t)n))continue;
        int match=!name||!strcmp(name,canonical);
        if(strlen(canonical)>=sizeof svc_name||strlen(slash)>=sizeof svc_proto)continue;
        unsigned count=0;size_t used=0;char *a;
        while((a=token(&p))){
            if(name&&!strcmp(name,a))match=1;
            size_t l=strlen(a)+1;
            if(count<32&&l<=sizeof svc_storage-used){
                svc_alias[count++]=svc_storage+used;memcpy(svc_storage+used,a,l);used+=l;
            }
        }
        if(!match)continue;
        strcpy(svc_name,canonical);strcpy(svc_proto,slash);svc_alias[count]=0;
        service=(struct servent){svc_name,svc_alias,(int)htons((uint16_t)n),svc_proto};
        free(line);fclose(f);return &service;
    }
    int failed=ferror(f),saved=errno;free(line);fclose(f);errno=failed?(saved?saved:EIO):0;return 0;
}
struct servent *getservbyname(const char *name,const char *proto){
    if(!name){errno=EINVAL;return 0;}return find_service(name,0,proto);
}
struct servent *getservbyport(int port,const char *proto){return find_service(0,port,proto);}
