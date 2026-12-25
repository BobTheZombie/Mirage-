#include <string.h>
#include <mirage/tls.h>
#include <strings.h>
#include <stdlib.h>
#include <ctype.h>
#include <errno.h>
#include <stdint.h>
/* Opt-in userspace SSE2. The x86-64 MTSS FXSAVE/XSAVE path must
 * preserve XMM across preemption. Never use AVX or change the direction flag.
 * MOVDQU supports unaligned addresses; scalar tails never overread. */
#ifdef MIRAGE_HW_PROCESSING
typedef uint32_t mirage_fill128 __attribute__((vector_size(16)));
static inline void copy16(unsigned char *d,const unsigned char *s){
    __asm__ volatile("movdqu (%1),%%xmm0; movdqu %%xmm0,(%0)"
                     ::"r"(d),"r"(s):"xmm0","memory");
}
#endif
static void copy_forward(unsigned char *d,const unsigned char *s,size_t n){
#ifdef MIRAGE_HW_PROCESSING
    while(n>=64){
        copy16(d,s);copy16(d+16,s+16);copy16(d+32,s+32);copy16(d+48,s+48);
        d+=64;s+=64;n-=64;
    }
    while(n>=16){copy16(d,s);d+=16;s+=16;n-=16;}
#endif
    while(n--)*d++=*s++;
}
void *memcpy(void *d,const void *s,size_t n){
    copy_forward(d,s,n);
    return d;
}
void *memmove(void *d,const void *s,size_t n){
    unsigned char *a=d;const unsigned char *b=s;
    if(!n||a==b)return d;
    if((uintptr_t)a<(uintptr_t)b||(uintptr_t)a-(uintptr_t)b>=n)
        copy_forward(a,b,n);
    else{
#ifdef MIRAGE_HW_PROCESSING
        while(n>=16){n-=16;copy16(a+n,b+n);}
#endif
        while(n){--n;a[n]=b[n];}
    }
    return d;
}
void *memset(void *d,int c,size_t n){
    unsigned char *a=d;unsigned char byte=(unsigned char)c;
#ifdef MIRAGE_HW_PROCESSING
    if(n>=16){
        uint32_t word=(uint32_t)byte*UINT32_C(0x01010101);
        mirage_fill128 pattern={word,word,word,word};
        while(n>=64){
            __asm__ volatile("movdqu %1,(%0); movdqu %1,16(%0); "
                             "movdqu %1,32(%0); movdqu %1,48(%0)"
                             ::"r"(a),"x"(pattern):"memory");
            a+=64;n-=64;
        }
        while(n>=16){
            __asm__ volatile("movdqu %1,(%0)"::"r"(a),"x"(pattern):"memory");
            a+=16;n-=16;
        }
    }
#endif
    while(n--)*a++=byte;
    return d;
}
/* Isolated optimization: bounded unaligned integer loads; no REP state,
 * direction flag, SIMD, or reads beyond the supplied length. */
int memcmp(const void *a,const void *b,size_t n){
    const unsigned char *x=a,*y=b;
    while(n>=8){
        uint64_t l,r;
        __asm__ volatile("movq (%1),%0":"=r"(l):"r"(x):"memory");
        __asm__ volatile("movq (%1),%0":"=r"(r):"r"(y):"memory");
        uint64_t diff=l^r;
        if(diff){
            unsigned shift=(unsigned)__builtin_ctzll(diff)&~7U;
            return (int)(unsigned char)(l>>shift)-(int)(unsigned char)(r>>shift);
        }
        x+=8;y+=8;n-=8;
    }
    while(n--){if(*x!=*y)return (int)*x-(int)*y;++x;++y;}
    return 0;
}
void *memchr(const void *p,int c,size_t n){const unsigned char *a=p;for(size_t i=0;i<n;i++)if(a[i]==(unsigned char)c)return (void *)(a+i);return 0;}
size_t strlen(const char *s){size_t n=0;while(s[n])n++;return n;}
size_t strnlen(const char *s,size_t m){size_t n=0;while(n<m&&s[n])n++;return n;}
int strncmp(const char *a,const char *b,size_t n){while(n--){unsigned char x=*a++,y=*b++;if(x!=y||!x)return x-y;}return 0;}
int strcmp(const char *a,const char *b){return strncmp(a,b,SIZE_MAX);}
char *strcpy(char *d,const char *s){memcpy(d,s,strlen(s)+1);return d;}
char *strncpy(char *d,const char *s,size_t n){size_t k=strnlen(s,n);memcpy(d,s,k);memset(d+k,0,n-k);return d;}
char *strcat(char *d,const char *s){strcpy(d+strlen(d),s);return d;}
char *strncat(char *d,const char *s,size_t n){size_t k=strnlen(s,n),i=strlen(d);memcpy(d+i,s,k);d[i+k]=0;return d;}
char *strchr(const char *s,int c){do{if((unsigned char)*s==(unsigned char)c)return (char *)s;}while(*s++);return 0;}
char *strrchr(const char *s,int c){const char *p=0;do{if((unsigned char)*s==(unsigned char)c)p=s;}while(*s++);return (char *)p;}
char *strstr(const char *s,const char *p){size_t n=strlen(p);if(!n)return (char *)s;for(;*s;s++)if(!strncmp(s,p,n))return (char *)s;return 0;}
char *strndup(const char *s,size_t n){size_t k=strnlen(s,n);char *p=malloc(k+1);if(p){memcpy(p,s,k);p[k]=0;}return p;}
char *strdup(const char *s){return strndup(s,strlen(s));}
void bzero(void *p,size_t n){memset(p,0,n);}
void bcopy(const void *s,void *d,size_t n){memmove(d,s,n);}
int bcmp(const void *a,const void *b,size_t n){return memcmp(a,b,n);}
int isdigit(int c){return c>='0'&&c<='9';}
int isupper(int c){return c>='A'&&c<='Z';}
int islower(int c){return c>='a'&&c<='z';}
int isalpha(int c){return isupper(c)||islower(c);}
int isalnum(int c){return isalpha(c)||isdigit(c);}
int isblank(int c){return c==' '||c=='\t';}
int isspace(int c){return c==' '||(c>=9&&c<=13);}
int iscntrl(int c){return (c>=0&&c<32)||c==127;}
int isprint(int c){return c>=32&&c<127;}
int isgraph(int c){return c>32&&c<127;}
int ispunct(int c){return isgraph(c)&&!isalnum(c);}
int tolower(int c){return isupper(c)?c+32:c;}
int toupper(int c){return islower(c)?c-32:c;}
int isxdigit(int c){return isdigit(c)||(tolower(c)>='a'&&tolower(c)<='f');}
int strncasecmp(const char *a,const char *b,size_t n){while(n--){int x=tolower((unsigned char)*a++),y=tolower((unsigned char)*b++);if(x!=y||!x)return x-y;}return 0;}
int strcasecmp(const char *a,const char *b){return strncasecmp(a,b,SIZE_MAX);}
char *strerror(int e){switch(e){case 0:return "Success";case ENOENT:return "No such file or directory";case EACCES:return "Permission denied";case EINVAL:return "Invalid argument";case ENOMEM:return "Out of memory";case EBADF:return "Bad file descriptor";case EIO:return "I/O error";case EAGAIN:return "Try again";case EROFS:return "Read-only filesystem";case ENOSYS:return "Not implemented";case ENOTSUP:return "Not supported";case EAFNOSUPPORT:return "Address family not supported";case EPROTONOSUPPORT:return "Protocol not supported";case ENOTSOCK:return "Not a socket";case EADDRINUSE:return "Address already in use";case EADDRNOTAVAIL:return "Address not available";case ENETUNREACH:return "Network unreachable";case ECONNRESET:return "Connection reset";case ENOTCONN:return "Not connected";case ECONNREFUSED:return "Connection refused";case ETIMEDOUT:return "Connection timed out";case EEXIST:return "File exists";case ENOTDIR:return "Not a directory";case EISDIR:return "Is a directory";case ENOSPC:return "No space left";case ERANGE:return "Result out of range";default:return "Unknown error";}}


void *memrchr(const void *p,int c,size_t n){const unsigned char *s=p;while(n){--n;if(s[n]==(unsigned char)c)return (void *)(s+n);}return 0;}
void *mempcpy(void *d,const void *s,size_t n){memcpy(d,s,n);return (char *)d+n;}
char *stpcpy(char *d,const char *s){size_t n=strlen(s);memcpy(d,s,n+1);return d+n;}
char *stpncpy(char *d,const char *s,size_t n){size_t k=strnlen(s,n);memcpy(d,s,k);memset(d+k,0,n-k);return d+k;}
char *strchrnul(const char *s,int c){while(*s && (unsigned char)*s!=(unsigned char)c)++s;return (char *)s;}
size_t strspn(const char *s,const char *set){size_t n=0;while(s[n]&&strchr(set,s[n]))++n;return n;}
size_t strcspn(const char *s,const char *set){size_t n=0;while(s[n]&&!strchr(set,s[n]))++n;return n;}
char *strpbrk(const char *s,const char *set){s+=strcspn(s,set);return *s?(char *)s:0;}
char *strtok_r(char *s,const char *sep,char **save){
    if(!s)s=*save;
    if(!s)return NULL;
    s+=strspn(s,sep);
    if(!*s){*save=s;return NULL;}
    char *end=s+strcspn(s,sep);
    if(*end)*end++=0;
    *save=end;
    return s;
}
/* The native runtime keeps the saved cursor per thread; nested parsing
 * in the same thread still requires strtok_r. */
char *strtok(char *s,const char *sep){
    return strtok_r(s,sep,&__mirage_tls_current()->strtok_cursor);
}
int strcoll(const char *a,const char *b){return strcmp(a,b);}
size_t strxfrm(char *d,const char *s,size_t n){size_t len=strlen(s);if(n){size_t k=len<n?len+1:n;memcpy(d,s,k);}return len;}

int isascii(int c){return (unsigned)c<=127u;}
int toascii(int c){return c&127;}

/* Read-only classification table for the C/POSIX locale, including EOF. */
const char _ctype_[257]={
    0x00,0x20,0x20,0x20,0x20,0x20,0x20,0x20,0x20,0x20,0x28,0x28,0x28,0x28,0x28,0x20,
    0x20,0x20,0x20,0x20,0x20,0x20,0x20,0x20,0x20,0x20,0x20,0x20,0x20,0x20,0x20,0x20,
    0x20,(char)0x88,0x10,0x10,0x10,0x10,0x10,0x10,0x10,0x10,0x10,0x10,0x10,0x10,0x10,0x10,
    0x10,0x04,0x04,0x04,0x04,0x04,0x04,0x04,0x04,0x04,0x04,0x10,0x10,0x10,0x10,0x10,
    0x10,0x10,0x41,0x41,0x41,0x41,0x41,0x41,0x01,0x01,0x01,0x01,0x01,0x01,0x01,0x01,
    0x01,0x01,0x01,0x01,0x01,0x01,0x01,0x01,0x01,0x01,0x01,0x01,0x10,0x10,0x10,0x10,
    0x10,0x10,0x42,0x42,0x42,0x42,0x42,0x42,0x02,0x02,0x02,0x02,0x02,0x02,0x02,0x02,
    0x02,0x02,0x02,0x02,0x02,0x02,0x02,0x02,0x02,0x02,0x02,0x02,0x10,0x10,0x10,0x10,
    0x20,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,
    0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,
    0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,
    0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,
    0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,
    0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,
    0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,
    0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x00,
    0x00,
};
const char *__ctype_ptr__=_ctype_;
