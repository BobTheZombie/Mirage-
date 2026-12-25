#include <stdio.h>
#include <wchar.h>
#include <ctype.h>
#include <stdio_ext.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <fcntl.h>
#include <errno.h>
#include <limits.h>
#include <stdint.h>
#include <stddef.h>
#include <pthread.h>
#include <sys/stat.h>
enum { STREAM_IDLE, STREAM_READ, STREAM_WRITE };
struct __mirage_FILE {
    int fd, eof, error, dynamic, pushback;
    int access, direction;
    unsigned char pushed_byte;
    unsigned char *buffer;
    size_t capacity,position,end;
    int owns_buffer,started;
    int buffering; /* 0=lazy output default, 1=full, 2=line, 3=none */
    FILE *next;
};
static FILE streams[3]={
    {.fd=0,.pushback=EOF,.access=O_RDONLY},
    {.fd=1,.pushback=EOF,.access=O_WRONLY},
    {.fd=2,.pushback=EOF,.access=O_WRONLY,.buffering=3}
};
FILE *stdin=&streams[0],*stdout=&streams[1],*stderr=&streams[2];
enum { BUFFER_AUTO, BUFFER_FULL, BUFFER_LINE, BUFFER_NONE };
#define OUTPUT_BUFFER_BYTES 16384U
static FILE *open_streams;
static pthread_mutex_t streams_lock=PTHREAD_MUTEX_INITIALIZER;
static void register_stream(FILE *f){
    if(pthread_mutex_lock(&streams_lock))abort();
    f->next=open_streams;open_streams=f;
    if(pthread_mutex_unlock(&streams_lock))abort();
}
static void unregister_stream(FILE *f){
    if(pthread_mutex_lock(&streams_lock))abort();
    FILE **p=&open_streams;
    while(*p&&*p!=f)p=&(*p)->next;
    if(*p)*p=f->next;
    if(pthread_mutex_unlock(&streams_lock))abort();
}
static void default_output_buffer(FILE *f){
    if(f->buffering!=BUFFER_AUTO)return;
    int saved=errno;
    int mode=isatty(f->fd)?BUFFER_LINE:BUFFER_FULL;
    f->buffer=malloc(OUTPUT_BUFFER_BYTES);
    if(f->buffer){
        f->capacity=OUTPUT_BUFFER_BYTES;f->owns_buffer=1;f->buffering=mode;
    }else f->buffering=BUFFER_NONE;
    errno=saved;
}
static size_t raw_write(FILE *f,const unsigned char *p,size_t n){
    size_t k=0;
    while(k<n){
        size_t chunk=n-k;if(chunk>(size_t)SSIZE_MAX)chunk=SSIZE_MAX;
        ssize_t r=write(f->fd,p+k,chunk);
        if(r<0&&errno==EINTR)continue;
        if(r<=0){if(!r)errno=EIO;f->error=1;break;}
        k+=(size_t)r;
    }
    return k;
}
static int flush_output(FILE *f){
    if(f->direction!=STREAM_WRITE||!f->end)return 0;
    size_t k=raw_write(f,f->buffer,f->end);
    if(k<f->end){
        memmove(f->buffer,f->buffer+k,f->end-k);
        f->end-=k;return EOF;
    }
    f->position=f->end=0;return 0;
}
static int mode_flags(const char *m){if(!m||!*m)return -1;int f=*m=='r'?O_RDONLY:*m=='w'?O_WRONLY|O_CREAT|O_TRUNC:*m=='a'?O_WRONLY|O_CREAT|O_APPEND:-1;if(f<0)return -1;for(m++;*m;m++){if(*m=='+')f=(f&~O_ACCMODE)|O_RDWR;else if(*m!='b')return -1;}return f;}
FILE *fdopen(int fd,const char *m){
    int flags=mode_flags(m);
    if(flags<0){errno=EINVAL;return 0;}
    int actual=fcntl(fd,F_GETFL);
    if(actual<0)return 0;
    int access=flags&O_ACCMODE;
    if((access!=O_WRONLY&&(actual&O_ACCMODE)==O_WRONLY)||
       (access!=O_RDONLY&&(actual&O_ACCMODE)==O_RDONLY)){errno=EINVAL;return 0;}
    FILE *f=malloc(sizeof *f);if(!f)return 0;
    if((flags&O_APPEND)&&!(actual&O_APPEND)&&fcntl(fd,F_SETFL,actual|O_APPEND)<0){
        int e=errno;free(f);errno=e;return 0;
    }
    *f=(FILE){.fd=fd,.dynamic=1,.pushback=EOF,.access=access};
    register_stream(f);
    return f;
}
FILE *fopen(const char *p,const char *m){int flags=mode_flags(m);if(flags<0){errno=EINVAL;return 0;}int fd=open(p,flags,0666);if(fd<0)return 0;FILE *f=fdopen(fd,m);if(!f){int e=errno;close(fd);errno=e;}return f;}
static size_t unread(FILE *f){return f->direction==STREAM_WRITE?0:f->end-f->position+(f->pushback!=EOF);}
static void discard_input(FILE *f){f->position=f->end=0;f->pushback=EOF;}
int setvbuf(FILE *f,char *buf,int mode,size_t n){
    if(!f||f->fd<0){errno=EBADF;return -1;}
    if(f->started){errno=EINVAL;return -1;}
    if(mode!=_IOFBF&&mode!=_IOLBF&&mode!=_IONBF){errno=EINVAL;return -1;}
    /* setvbuf applies before the first I/O operation. */
    unsigned char *p=0;int owned=0;
    if(mode!=_IONBF){
        if(!n)n=BUFSIZ;
        if(n>=(size_t)LONG_MAX){errno=EINVAL;return -1;}
        p=(unsigned char *)buf;
        if(!p){p=malloc(n);if(!p)return -1;owned=1;}
    }
    if(f->owns_buffer&&f->buffer!=p)free(f->buffer);
    else if(f->owns_buffer&&f->buffer==p)owned=1;
    f->buffer=p;f->capacity=p?n:0;f->owns_buffer=owned;
    f->buffering=mode==_IONBF?BUFFER_NONE:mode==_IOLBF?BUFFER_LINE:BUFFER_FULL;
    discard_input(f);
    return 0;
}
void setbuf(FILE *f,char *buf){(void)setvbuf(f,buf,buf?_IOFBF:_IONBF,buf?BUFSIZ:0);}
int fclose(FILE *f){
    if(!f||f->fd<0){errno=EBADF;return EOF;}
    if(f->dynamic)unregister_stream(f);
    int flushed=flush_output(f),saved=errno;
    int r=close(f->fd);
    if(flushed==EOF)r=EOF;else saved=errno;
    f->fd=-1;if(f->owns_buffer)free(f->buffer);
    f->buffer=0;f->capacity=0;f->owns_buffer=0;discard_input(f);
    if(f->dynamic)free(f);
    errno=saved;return r;
}
/* Reassociate an existing stream, including stdin/stdout/stderr.
 * Closing the old descriptor before open also permits reopening at the
 * descriptor limit. Flush pending output before replacing the stream. */
FILE *freopen(const char *path,const char *mode,FILE *f){
    if(!f||f->fd<0){errno=EBADF;return NULL;}
    int flags=mode_flags(mode);
    int oldfd=f->fd,dynamic=f->dynamic;
    int flushed=fflush(f),flush_error=errno;
    FILE *next=f->next;
    (void)close(oldfd);
    if(f->owns_buffer)free(f->buffer);
    *f=(FILE){.fd=-1,.dynamic=dynamic,.pushback=EOF,.next=next};
    int error;
    if(flushed==EOF){error=flush_error;goto fail;}
    if(flags<0){error=EINVAL;goto fail;}
    /* Changing mode without a pathname is implementation-defined.
     * Mirage cannot reliably reopen the same inode by name or handle. */
    if(!path){error=ENOTSUP;goto fail;}
    int fd=open(path,flags,0666);
    if(fd<0){error=errno;goto fail;}
    if(fd!=oldfd){
        if(dup2(fd,oldfd)<0){error=errno;(void)close(fd);goto fail;}
        (void)close(fd);
    }
    *f=(FILE){.fd=oldfd,.dynamic=dynamic,.pushback=EOF,.access=flags&O_ACCMODE,.next=next,.buffering=f==stderr?BUFFER_NONE:BUFFER_AUTO};
    return f;
fail:
    if(dynamic){unregister_stream(f);free(f);}
    errno=error;
    return NULL;
}
int fflush(FILE *f){
    /* Flush all pending output, including dynamically opened streams. */
    if(!f){
        int result=0,saved=0;
        if(pthread_mutex_lock(&streams_lock)){errno=EIO;return EOF;}
        for(unsigned i=0;i<3;i++)
            if(streams[i].fd>=0&&flush_output(&streams[i])==EOF){result=EOF;saved=errno;}
        for(FILE *p=open_streams;p;p=p->next)
            if(p->fd>=0&&flush_output(p)==EOF){result=EOF;saved=errno;}
        if(pthread_mutex_unlock(&streams_lock))abort();
        if(result==EOF)errno=saved;
        return result;
    }
    if(f->fd<0){errno=EBADF;return EOF;}
    if(f->direction==STREAM_WRITE){
        if(flush_output(f)==EOF)return EOF;
        f->direction=STREAM_IDLE;return 0;
    }
    /* Restore the logical offset before dropping seekable read-ahead. */
    size_t pending=unread(f);
    if(pending){
        int saved=errno;
        if(lseek(f->fd,-(off_t)pending,SEEK_CUR)<0){
            if(errno==ESPIPE){errno=saved;return 0;}
            return EOF;
        }
    }
    discard_input(f);
    f->direction=STREAM_IDLE;
    return 0;
}
int __freadable(FILE *f){return f->access!=O_WRONLY;}
int __fwritable(FILE *f){return f->access!=O_RDONLY;}
int __freading(FILE *f){
    return f->access==O_RDONLY||(f->access==O_RDWR&&f->direction==STREAM_READ);
}
int __fwriting(FILE *f){
    return f->access==O_WRONLY||(f->access==O_RDWR&&f->direction==STREAM_WRITE);
}
size_t __fpending(FILE *f){return f->direction==STREAM_WRITE?f->end:0;}
size_t __fbufsize(FILE *f){return f->capacity;}
int __flbf(FILE *f){return f->buffering==BUFFER_LINE;}
size_t __freadahead(FILE *f){return unread(f);}
const char *__freadptr(FILE *f,size_t *n){
    if(f->direction==STREAM_WRITE){*n=0;return NULL;}
    if(f->pushback!=EOF){*n=1;return (const char *)&f->pushed_byte;}
    *n=f->end-f->position;
    return *n?(const char *)f->buffer+f->position:0;
}
void __freadptrinc(FILE *f,size_t n){
    if(f->direction==STREAM_WRITE)return;
    if(f->pushback!=EOF){if(n==1)f->pushback=EOF;return;}
    if(n<=f->end-f->position)f->position+=n;
}
void __fseterr(FILE *f){f->error=1;}
void __fpurge(FILE *f){discard_input(f);}
int fpurge(FILE *f){__fpurge(f);return 0;}
int fileno(FILE *f){return f->fd;}
int feof(FILE *f){return f->eof;}
int ferror(FILE *f){return f->error;}
void clearerr(FILE *f){f->eof=f->error=0;}
size_t fread(void *p,size_t s,size_t n,FILE *f){
    if(!s||!n)return 0;
    f->started=1;
    if(!__freadable(f)){errno=EBADF;f->error=1;return 0;}
    if(f->direction==STREAM_WRITE&&fflush(f)==EOF){f->error=1;return 0;}
    if(f==stdin&&stdout->buffering==BUFFER_LINE)(void)fflush(stdout);
    f->direction=STREAM_READ;
    if(n>SIZE_MAX/s){errno=EOVERFLOW;f->error=1;return 0;}
    size_t k=0,total=s*n;
    if(f->pushback!=EOF){((unsigned char*)p)[k++]=(unsigned char)f->pushback;f->pushback=EOF;}
    while(k<total){
        size_t avail=f->end-f->position;
        if(avail){
            size_t take=avail<total-k?avail:total-k;
            memcpy((char*)p+k,f->buffer+f->position,take);
            f->position+=take;k+=take;continue;
        }
        f->position=f->end=0;
        /* Large reads can bypass the empty buffer. */
        int fill=f->capacity&&total-k<f->capacity;
        size_t want=fill?f->capacity:total-k;
        if(want>(size_t)SSIZE_MAX)want=SSIZE_MAX;
        ssize_t r=read(f->fd,fill?(void*)f->buffer:(char*)p+k,want);
        if(r<0){f->error=1;break;}
        if(!r){f->eof=1;break;}
        if(fill)f->end=(size_t)r;
        else k+=(size_t)r;
    }
    return k/s;
}
size_t fwrite(const void *p,size_t s,size_t n,FILE *f){
    if(!s||!n)return 0;
    if(f->fd<0||!__fwritable(f)){errno=EBADF;f->error=1;return 0;}
    if(n>SIZE_MAX/s){errno=EOVERFLOW;f->error=1;return 0;}
    if(f->direction==STREAM_READ){
        if(fflush(f)==EOF){f->error=1;return 0;}
        if(unread(f)){errno=ESPIPE;f->error=1;return 0;}
    }
    f->started=1;f->direction=STREAM_WRITE;
    default_output_buffer(f);
    const unsigned char *data=p;
    size_t k=0,total=s*n;
    if(!f->capacity)return raw_write(f,data,total)/s;
    while(k<total){
        if(f->end==f->capacity&&flush_output(f)==EOF)break;
        if(f->buffering==BUFFER_FULL&&!f->end&&total-k>=f->capacity){
            size_t direct=(total-k)/f->capacity*f->capacity;
            size_t done=raw_write(f,data+k,direct);
            k+=done;if(done!=direct)break;
            continue;
        }
        size_t take=total-k,space=f->capacity-f->end;
        if(take>space)take=space;
        int line=0;
        if(f->buffering==BUFFER_LINE){
            const unsigned char *nl=memchr(data+k,'\n',take);
            if(nl){take=(size_t)(nl-(data+k))+1;line=1;}
        }
        memcpy(f->buffer+f->end,data+k,take);
        f->end+=take;k+=take;
        if((line||f->end==f->capacity)&&flush_output(f)==EOF){
            /* Preserve earlier accepted bytes, but do not retain new
             * unwritten bytes that the caller may retry. */
            size_t unsent=f->end<take?f->end:take;
            f->end-=unsent;k-=unsent;break;
        }
    }
    return k/s;
}
int fgetc(FILE *f){unsigned char c;return fread(&c,1,1,f)==1?c:EOF;}
int ungetc(int c,FILE *f){
    if(c==EOF||f->pushback!=EOF||!__freadable(f))return EOF;
    if(f->direction==STREAM_WRITE&&fflush(f)==EOF)return EOF;
    f->pushed_byte=(unsigned char)c;f->pushback=f->pushed_byte;
    f->started=1;f->direction=STREAM_READ;f->eof=0;return f->pushback;
}
int fputc(int c,FILE *f){unsigned char b=(unsigned char)c;return fwrite(&b,1,1,f)==1?b:EOF;}
#undef getc
#undef putc
int getc(FILE *f){return fgetc(f);}
int putc(int c,FILE *f){return fputc(c,f);}
int getchar(void){return fgetc(stdin);}
int putchar(int c){return fputc(c,stdout);}
char *fgets(char *p,int n,FILE *f){if(n<=0){errno=EINVAL;return 0;}int i=0;while(i<n-1){int c=fgetc(f);if(c==EOF)break;p[i++]=(char)c;if(c=='\n')break;}p[i]=0;return i||n==1?p:0;}
int fputs(const char *s,FILE *f){size_t n=strlen(s);return fwrite(s,1,n,f)==n?0:EOF;}
int puts(const char *s){return fputs(s,stdout)==EOF||fputc('\n',stdout)==EOF?EOF:0;}
int fseeko(FILE *f,off_t o,int w){
    if(f->direction==STREAM_WRITE&&fflush(f)==EOF)return -1;
    size_t pending=unread(f);
    if(w==SEEK_CUR&&pending){
        if(o<LONG_MIN+(off_t)pending){errno=EOVERFLOW;return -1;}
        o-=(off_t)pending;
    }
    if(lseek(f->fd,o,w)<0)return -1;
    discard_input(f);f->eof=0;f->direction=STREAM_IDLE;f->started=1;return 0;
}
off_t ftello(FILE *f){
    off_t o=lseek(f->fd,0,SEEK_CUR);
    if(o<0)return -1;
    if(f->direction==STREAM_WRITE&&f->end){
        int flags=fcntl(f->fd,F_GETFL);
        if(flags<0)return -1;
        if(flags&O_APPEND){struct stat st;if(fstat(f->fd,&st)<0)return -1;o=st.st_size;}
        if(f->end>(size_t)(LONG_MAX-o)){errno=EOVERFLOW;return -1;}
        return o+(off_t)f->end;
    }
    size_t pending=unread(f);
    if((unsigned long)o<pending){errno=EINVAL;return -1;}
    return o-(off_t)pending;
}
int fseek(FILE *f,long o,int w){return fseeko(f,o,w);}
long ftell(FILE *f){return ftello(f);}
int fgetpos(FILE *f,fpos_t *p){
    if(!p){errno=EINVAL;return -1;}
    off_t n=ftello(f);if(n<0)return -1;*p=n;return 0;
}
int fsetpos(FILE *f,const fpos_t *p){
    if(!p){errno=EINVAL;return -1;}
    return fseeko(f,*p,SEEK_SET);
}
FILE *tmpfile(void){
    char path[]="/tmp/libc-XXXXXX";
    int fd=mkstemp(path);if(fd<0)return 0;
    if(unlink(path)<0){int e=errno;close(fd);errno=e;return 0;}
    FILE *f=fdopen(fd,"w+b");
    if(!f){int e=errno;close(fd);errno=e;}
    return f;
}
void rewind(FILE *f){(void)fseek(f,0,SEEK_SET);clearerr(f);}
void perror(const char *s){int e=errno;if(s&&*s){fputs(s,stderr);fputs(": ",stderr);}fputs(strerror(e),stderr);fputc('\n',stderr);errno=e;}
/* Shared integer, string and floating-point formatter. Wide and positional
 * conversions remain explicit ENOTSUP pending locale and parser support. */
struct sink{FILE *f;char *buf;size_t cap,count;int failed;};
static void emit(struct sink *s,char c){if(s->failed)return;if(s->count>=INT_MAX){errno=EOVERFLOW;s->failed=1;return;}if(s->f){if(fputc(c,s->f)==EOF){s->failed=1;return;}}else if(s->cap&&s->count<s->cap-1)s->buf[s->count]=c;s->count++;}
static void repeat(struct sink *s,char c,size_t n){
    if(s->failed)return;
    if(n>(size_t)INT_MAX-s->count){errno=EOVERFLOW;s->failed=1;return;}
    if(!s->f){
        size_t room=s->cap&&s->count<s->cap-1?s->cap-1-s->count:0;
        if(room>n)room=n;
        if(room)memset(s->buf+s->count,c,room);
        s->count+=n;return;
    }
    char block[64];memset(block,c,sizeof block);
    while(n){size_t k=n<sizeof block?n:sizeof block;if(fwrite(block,1,k,s->f)!=k){s->failed=1;return;}s->count+=k;n-=k;}
}
static int decimal(const char **p){
    int n=0;
    while(**p>='0'&&**p<='9'){
        int d=*(*p)++-'0';
        if(n>(INT_MAX-d)/10){errno=EOVERFLOW;return -1;}
        n=n*10+d;
    }
    return n;
}
/* Exact binary-to-decimal conversion for the AMD64 x87 long-double ABI.
 * A finite value is mantissa * 2^exponent. Multiplying by powers of 2
 * or 5 gives an exact decimal integer; no intermediate FP rounding or
 * dependence on host libc is required. Round to nearest, ties to even.
 * The bounds cover the full 80-bit extended precision exponent range. */
_Static_assert(__LDBL_MANT_DIG__==64 && __SIZEOF_LONG_DOUBLE__==16,"Mirage AMD64 long double ABI");
#define FP_BASE 1000000000U
#define FP_LIMBS 1300
#define FP_DIGITS 12000
struct fp_decimal { char digits[FP_DIGITS]; size_t n; int exponent; };
static size_t unsigned_digits(char *out,unsigned v,unsigned min_width){
    char reverse[16];size_t n=0;
    do{reverse[n++]=(char)('0'+v%10);v/=10;}while(v);
    while(n<min_width)reverse[n++]='0';
    for(size_t i=0;i<n;i++)out[i]=reverse[n-i-1];
    return n;
}
static int exact_decimal(struct fp_decimal *d,uint64_t mantissa,int exponent){
    if(!mantissa){d->digits[0]='0';d->n=1;d->exponent=0;return 0;}
    while(exponent<0&&!(mantissa&1)){mantissa>>=1;exponent++;}
    uint32_t limbs[FP_LIMBS];size_t count=0;
    do{limbs[count++]=(uint32_t)(mantissa%FP_BASE);mantissa/=FP_BASE;}while(mantissa);
    unsigned factor=exponent<0?5U:2U;
    int steps=exponent<0?-exponent:exponent;
    for(int k=0;k<steps;k++){
        uint64_t carry=0;
        for(size_t j=0;j<count;j++){
            uint64_t v=(uint64_t)limbs[j]*factor+carry;
            limbs[j]=(uint32_t)(v%FP_BASE);carry=v/FP_BASE;
        }
        if(carry){if(count==FP_LIMBS)return -1;limbs[count++]=(uint32_t)carry;}
    }
    size_t n=unsigned_digits(d->digits,limbs[count-1],1);
    while(--count){
        if(n+9>FP_DIGITS)return -1;
        n+=unsigned_digits(d->digits+n,limbs[count-1],9);
    }
    d->n=n;d->exponent=(int)n-1-(exponent<0?-exponent:0);
    return 0;
}
static int nonzero_tail(const char *p,size_t n){
    for(size_t i=0;i<n;i++)if(p[i]!='0')return 1;
    return 0;
}
static void round_decimal(struct fp_decimal *d,int64_t keep){
    if(keep>=(int64_t)d->n)return;
    if(keep<=0){
        int up=keep==0&&(d->digits[0]>'5'||(d->digits[0]=='5'&&nonzero_tail(d->digits+1,d->n-1)));
        if(up){d->digits[0]='1';d->exponent++;}
        else{d->digits[0]='0';d->exponent=0;}
        d->n=1;return;
    }
    size_t k=(size_t)keep;
    int up=d->digits[k]>'5'||(d->digits[k]=='5'&&((d->digits[k-1]-'0')%2||nonzero_tail(d->digits+k+1,d->n-k-1)));
    d->n=k;
    if(!up)return;
    while(k&&d->digits[k-1]=='9'){d->digits[--k]='0';}
    if(k){d->digits[k-1]++;return;}
    d->digits[0]='1';d->n=1;d->exponent++;
}
static void emit_range(struct sink *s,const char *digits,size_t n,int64_t start,size_t length){
    if(start<0){
        size_t zeros=(size_t)(-start);
        if(zeros>length)zeros=length;
        repeat(s,'0',zeros);length-=zeros;start+=(int64_t)zeros;
    }
    if(!length||s->failed)return;
    size_t from=(size_t)start;
    size_t take=from<n?n-from:0;if(take>length)take=length;
    for(size_t i=0;i<take&&!s->failed;i++)emit(s,digits[from+i]);
    repeat(s,'0',length-take);
}
static size_t exponent_text(char *out,char marker,int exponent,unsigned min_width){
    out[0]=marker;out[1]=exponent<0?'-':'+';
    return 2+unsigned_digits(out+2,(unsigned)(exponent<0?-exponent:exponent),min_width);
}
static size_t fp_header(struct sink *s,const char *prefix,size_t pn,size_t body,int width,int left,int zero){
    size_t len=pn+body;
    if(len>(size_t)INT_MAX-s->count){errno=EOVERFLOW;s->failed=1;return 0;}
    size_t pad=(size_t)width>len?(size_t)width-len:0;
    if(!left&&!zero)repeat(s,' ',pad);
    for(size_t i=0;i<pn;i++)emit(s,prefix[i]);
    if(!left&&zero)repeat(s,'0',pad);
    return left?pad:0;
}
static void format_fp(struct sink *s,long double value,char c,int width,int prec,int left,int plus,int space,int alt,int zero){
    unsigned char raw[16];memcpy(raw,&value,sizeof raw);
    uint64_t mantissa=0;
    for(unsigned i=0;i<8;i++)mantissa|=(uint64_t)raw[i]<<(8*i);
    unsigned se=(unsigned)raw[8]|(unsigned)raw[9]<<8;
    unsigned encoded=se&0x7fffU;
    char prefix[3];size_t pn=0;
    if(se&0x8000U)prefix[pn++]='-';else if(plus)prefix[pn++]='+';else if(space)prefix[pn++]=' ';
    int upper=c>='A'&&c<='Z';
    char kind=(char)(upper?c-'A'+'a':c);
    if(encoded==0x7fffU){
        int infinity=mantissa==(UINT64_C(1)<<63);
        const char *special=infinity?(upper?"INF":"inf"):(upper?"NAN":"nan");
        size_t pad=fp_header(s,prefix,pn,3,width,left,0);
        for(unsigned i=0;i<3;i++)emit(s,special[i]);
        repeat(s,' ',pad);return;
    }
    int exponent=(encoded?(int)encoded:1)-16383-63;
    if(kind=='a'){
        char hex[16];unsigned digits[16];unsigned lead=0;int power=0;
        if(mantissa){
            while(!(mantissa&(UINT64_C(1)<<63))){mantissa<<=1;exponent--;}
            lead=1;power=exponent+63;
        }
        uint64_t fraction=mantissa<<1;
        for(unsigned i=0;i<16;i++)digits[i]=(unsigned)((fraction>>(60-4*i))&15U);
        size_t n=16;
        if(prec>=0&&prec<16){
            n=(size_t)prec;
            int rest=0;for(size_t j=n+1;j<16;j++)if(digits[j])rest=1;
            unsigned last=n?digits[n-1]:lead;
            int up=digits[n]>8||(digits[n]==8&&(rest||(last&1)));
            if(up){
                size_t k=n;
                while(k&&digits[k-1]==15)digits[--k]=0;
                if(k)digits[k-1]++;else lead++;
                if(lead==2){lead=1;power++;}
            }
        }else if(prec<0){while(n&&!digits[n-1])n--;}
        const char *alphabet=upper?"0123456789ABCDEF":"0123456789abcdef";
        for(size_t i=0;i<n;i++)hex[i]=alphabet[digits[i]];
        size_t fractional=prec<0?n:(size_t)prec;
        char expbuf[16];size_t en=exponent_text(expbuf,upper?'P':'p',power,1);
        prefix[pn++]='0';prefix[pn++]=upper?'X':'x';
        size_t pad=fp_header(s,prefix,pn,1+(fractional||alt)+fractional+en,width,left,zero);
        emit(s,alphabet[lead]);if(fractional||alt)emit(s,'.');
        emit_range(s,hex,n,0,fractional);
        for(size_t i=0;i<en;i++)emit(s,expbuf[i]);
        repeat(s,' ',pad);return;
    }
    struct fp_decimal d;
    if(exact_decimal(&d,mantissa,exponent)<0){errno=EOVERFLOW;s->failed=1;return;}
    int p=prec<0?6:prec;
    int scientific=kind=='e';size_t fractional;
    if(kind=='g'){
        if(!p)p=1;
        round_decimal(&d,p);
        scientific=d.exponent<-4||d.exponent>=p;
        if(!alt)while(d.n>1&&d.digits[d.n-1]=='0')d.n--;
        int64_t f;
        if(scientific)f=alt?(int64_t)p-1:(int64_t)d.n-1;
        else f=alt?(int64_t)p-d.exponent-1:(int64_t)d.n-d.exponent-1;
        fractional=f>0?(size_t)f:0;
    }else{
        round_decimal(&d,scientific?(int64_t)p+1:(int64_t)p+d.exponent+1);
        fractional=(size_t)p;
    }
    char expbuf[16];size_t en=scientific?exponent_text(expbuf,upper?'E':'e',d.exponent,2):0;
    size_t whole=scientific||d.exponent<0?1:(size_t)d.exponent+1;
    size_t pad=fp_header(s,prefix,pn,whole+(fractional||alt)+fractional+en,width,left,zero);
    if(scientific)emit(s,d.digits[0]);
    else if(d.exponent<0)emit(s,'0');
    else emit_range(s,d.digits,d.n,0,whole);
    if(fractional||alt)emit(s,'.');
    emit_range(s,d.digits,d.n,scientific?1:(int64_t)d.exponent+1,fractional);
    for(size_t i=0;i<en;i++)emit(s,expbuf[i]);
    repeat(s,' ',pad);
}
enum { L_NONE,L_HH,L_H,L_L,L_LL,L_Z,L_J,L_T,L_CAP };
static int format(struct sink *s,const char *fmt,va_list args){
    va_list a;va_copy(a,args);
    while(*fmt&&!s->failed){
        char c=*fmt++;if(c!='%'){emit(s,c);continue;}
        int left=0,plus=0,space=0,alt=0,zero=0;
        for(;;){
            if(*fmt=='-')left=1;
            else if(*fmt=='+')plus=1;
            else if(*fmt==' ')space=1;
            else if(*fmt=='#')alt=1;
            else if(*fmt=='0')zero=1;
            else break;
            fmt++;
        }
        int width=0,prec=-1,len=L_NONE;
        if(*fmt=='*'){
            fmt++;width=va_arg(a,int);
            if(width==INT_MIN){errno=EOVERFLOW;s->failed=1;break;}
            if(width<0){left=1;width=-width;}
        }else if((width=decimal(&fmt))<0){s->failed=1;break;}
        if(*fmt=='.'){
            fmt++;
            if(*fmt=='*'){fmt++;prec=va_arg(a,int);if(prec<0)prec=-1;}
            else if((prec=decimal(&fmt))<0){s->failed=1;break;}
        }
        if(*fmt=='h'){fmt++;len=L_H;if(*fmt=='h'){fmt++;len=L_HH;}}
        else if(*fmt=='l'){fmt++;len=L_L;if(*fmt=='l'){fmt++;len=L_LL;}}
        else if(*fmt=='z'){fmt++;len=L_Z;}
        else if(*fmt=='j'){fmt++;len=L_J;}
        else if(*fmt=='t'){fmt++;len=L_T;}
        else if(*fmt=='L'){fmt++;len=L_CAP;}
        c=*fmt;if(!c){errno=EINVAL;s->failed=1;break;}fmt++;
        if(c=='%'&&len==L_NONE){emit(s,'%');continue;}
        if((c=='s'||c=='c')&&len==L_NONE){
            char ch;const char *p;size_t n;
            if(c=='c'){ch=(char)va_arg(a,int);p=&ch;n=1;}
            else{p=va_arg(a,const char*);if(!p)p="(null)";n=0;while((prec<0||n<(size_t)prec)&&p[n])n++;}
            size_t pad=(size_t)width>n?(size_t)width-n:0;
            if(!left)repeat(s,' ',pad);
            for(size_t i=0;i<n&&!s->failed;i++)emit(s,p[i]);
            if(left)repeat(s,' ',pad);
            continue;
        }
        if(c=='f'||c=='F'||c=='e'||c=='E'||c=='g'||c=='G'||c=='a'||c=='A'){
            if(len!=L_NONE&&len!=L_L&&len!=L_CAP){errno=EINVAL;s->failed=1;break;}
            long double value=len==L_CAP?va_arg(a,long double):(long double)va_arg(a,double);
            format_fp(s,value,c,width,prec,left,plus,space,alt,zero);
            continue;
        }
        int sign=c=='d'||c=='i',pointer=c=='p';
        if(len==L_CAP|| (pointer&&len!=L_NONE) ||
           (!sign&&!pointer&&c!='u'&&c!='o'&&c!='x'&&c!='X')){
            errno=ENOTSUP;s->failed=1;break;
        }
        unsigned long long v;char prefix[3];size_t pn=0;
        if(pointer){v=(uintptr_t)va_arg(a,void*);prefix[pn++]='0';prefix[pn++]='x';}
        else if(sign){
            long long x;
            switch(len){
            case L_HH:x=(signed char)va_arg(a,int);break;
            case L_H:x=(short)va_arg(a,int);break;
            case L_L:x=va_arg(a,long);break;
            case L_LL:x=va_arg(a,long long);break;
            case L_Z:x=va_arg(a,ssize_t);break;
            case L_J:x=va_arg(a,intmax_t);break;
            case L_T:x=va_arg(a,ptrdiff_t);break;
            default:x=va_arg(a,int);break;
            }
            if(x<0)prefix[pn++]='-';else if(plus)prefix[pn++]='+';else if(space)prefix[pn++]=' ';
            v=x<0?0ULL-(unsigned long long)x:(unsigned long long)x;
        }else{
            switch(len){
            case L_HH:v=(unsigned char)va_arg(a,int);break;
            case L_H:v=(unsigned short)va_arg(a,int);break;
            case L_L:v=va_arg(a,unsigned long);break;
            case L_LL:v=va_arg(a,unsigned long long);break;
            case L_Z:v=va_arg(a,size_t);break;
            case L_J:v=va_arg(a,uintmax_t);break;
            case L_T:v=va_arg(a,size_t);break; /* AMD64 unsigned ptrdiff_t counterpart */
            default:v=va_arg(a,unsigned int);break;
            }
        }
        unsigned base=c=='o'?8:(pointer||c=='x'||c=='X')?16:10;
        if(!pointer&&alt&&base==16&&v){prefix[pn++]='0';prefix[pn++]=c;}
        char b[65];size_t k=0;
        const char *digits=c=='X'?"0123456789ABCDEF":"0123456789abcdef";
        if(v||prec!=0||pointer){do{b[k++]=digits[v%base];v/=base;}while(v);}
        size_t zeros=prec>=0&&(size_t)prec>k?(size_t)prec-k:0;
        if(alt&&base==8&&!zeros&&(!k||b[k-1]!='0'))zeros=1;
        size_t total=pn+zeros+k,pad=(size_t)width>total?(size_t)width-total:0;
        if(!left&&!(zero&&prec<0))repeat(s,' ',pad);
        for(size_t i=0;i<pn;i++)emit(s,prefix[i]);
        if(!left&&zero&&prec<0)repeat(s,'0',pad);
        repeat(s,'0',zeros);
        while(k&&!s->failed)emit(s,b[--k]);
        if(left)repeat(s,' ',pad);
    }
    va_end(a);if(!s->f&&s->cap)s->buf[s->count<s->cap?s->count:s->cap-1]=0;return s->failed?-1:(int)s->count;
}
int vfprintf(FILE *f,const char *fmt,va_list a){struct sink s={.f=f};return format(&s,fmt,a);}
int vprintf(const char *fmt,va_list a){return vfprintf(stdout,fmt,a);}
int vsnprintf(char *p,size_t n,const char *fmt,va_list a){struct sink s={.buf=p,.cap=n};return format(&s,fmt,a);}
/* sprintf has the standard caller-provided-buffer contract. Reuse the
 * same formatter rather than linking the host libc or imposing a hidden cap. */
int vsprintf(char *p,const char *fmt,va_list a){return vsnprintf(p,SIZE_MAX,fmt,a);}
int sprintf(char *p,const char *fmt,...){va_list a;va_start(a,fmt);int r=vsprintf(p,fmt,a);va_end(a);return r;}
int fprintf(FILE *f,const char *fmt,...){va_list a;va_start(a,fmt);int r=vfprintf(f,fmt,a);va_end(a);return r;}
int printf(const char *fmt,...){va_list a;va_start(a,fmt);int r=vprintf(fmt,a);va_end(a);return r;}
int snprintf(char *p,size_t n,const char *fmt,...){va_list a;va_start(a,fmt);int r=vsnprintf(p,n,fmt,a);va_end(a);return r;}


ssize_t getdelim(char **line,size_t *cap,int delimiter,FILE *f){
    if(!line||!cap||!f){errno=EINVAL;return -1;}
    if(!*line||!*cap){char *p=realloc(*line,128);if(!p)return -1;*line=p;*cap=128;}
    size_t n=0;
    for(;;){
        if(n>=*cap-1){if(*cap>(size_t)SSIZE_MAX/2){errno=EOVERFLOW;return -1;}size_t next=*cap*2;char *p=realloc(*line,next);if(!p)return -1;*line=p;*cap=next;}
        int c=fgetc(f);if(c==EOF){if(ferror(f)||!n)return -1;break;}
        (*line)[n++]=(char)c;if(c==(unsigned char)delimiter)break;
    }
    (*line)[n]=0;return (ssize_t)n;
}
ssize_t getline(char **line,size_t *cap,FILE *f){return getdelim(line,cap,'\n',f);}

/* Unsupported format conversions continue to fail explicitly. */
int vasprintf(char **out,const char *fmt,va_list ap){
    if(!out){errno=EINVAL;return -1;}
    *out=0;
    va_list copy;va_copy(copy,ap);
    int n=vsnprintf(0,0,fmt,copy);va_end(copy);
    if(n<0)return -1;
    char *s=malloc((size_t)n+1);if(!s)return -1;
    va_copy(copy,ap);
    int m=vsnprintf(s,(size_t)n+1,fmt,copy);va_end(copy);
    if(m!=n){free(s);if(m>=0)errno=EIO;return -1;}
    *out=s;return n;
}
int asprintf(char **out,const char *fmt,...){
    va_list ap;va_start(ap,fmt);int n=vasprintf(out,fmt,ap);va_end(ap);return n;
}


/* Integer and byte-oriented scanf engine for the C/POSIX locale.
 * One character of lookahead preserves the first unmatched stream byte.
 * Floating-point and wide-character conversions are not implemented yet. */
struct scan_input {
    FILE *file;
    const unsigned char *str;
    size_t consumed;
    int look;
};
static int scan_peek(struct scan_input *in) {
    if(in->look==-2)
        in->look=in->file?fgetc(in->file):(*in->str?*in->str:EOF);
    return in->look;
}
static int scan_take(struct scan_input *in) {
    int c=scan_peek(in);
    if(c!=EOF){
        if(!in->file)in->str++;
        in->consumed++;
        in->look=-2;
    }
    return c;
}
static void scan_space(struct scan_input *in) {
    while(isspace(scan_peek(in)))scan_take(in);
}
static int scan_digit(int c) {
    if(c>='0'&&c<='9')return c-'0';
    if(c>='a'&&c<='f')return c-'a'+10;
    if(c>='A'&&c<='F')return c-'A'+10;
    return -1;
}
enum scan_length { SC_DEF, SC_HH, SC_H, SC_L, SC_LL, SC_J, SC_Z, SC_T, SC_CAP };
static int scan_format(struct scan_input *in,const char *fmt,va_list ap) {
    va_list a;va_copy(a,ap);
    int assigned=0,completed=0,input_failure=0;
    while(*fmt){
        if(isspace((unsigned char)*fmt)){
            do{fmt++;}while(isspace((unsigned char)*fmt));
            scan_space(in);continue;
        }
        if(*fmt!='%'||fmt[1]=='%'){
            int expected=(unsigned char)*fmt++;
            if(expected=='%')fmt++;
            int c=scan_peek(in);
            if(c==EOF){input_failure=1;break;}
            if(c!=expected)break;
            scan_take(in);continue;
        }
        fmt++;
        int suppress=*fmt=='*';if(suppress)fmt++;
        size_t width=0;int has_width=0;
        while(*fmt>='0'&&*fmt<='9'){
            unsigned d=(unsigned)(*fmt++-'0');has_width=1;
            width=width>(SIZE_MAX-d)/10?SIZE_MAX:width*10+d;
        }
        if(has_width&&!width){errno=EINVAL;break;}
        if(!has_width)width=SIZE_MAX;
        enum scan_length len=SC_DEF;
        switch(*fmt){
        case 'h':fmt++;len=SC_H;if(*fmt=='h'){fmt++;len=SC_HH;}break;
        case 'l':fmt++;len=SC_L;if(*fmt=='l'){fmt++;len=SC_LL;}break;
        case 'j':fmt++;len=SC_J;break;
        case 'z':fmt++;len=SC_Z;break;
        case 't':fmt++;len=SC_T;break;
        case 'L':fmt++;len=SC_CAP;break;
        default:break;
        }
        int conv=(unsigned char)*fmt;
        if(!conv){errno=EINVAL;break;}
        fmt++;
        if(conv=='n'){
            if(!suppress){
                switch(len){
                case SC_HH:*va_arg(a,signed char*)=(signed char)in->consumed;break;
                case SC_H:*va_arg(a,short*)=(short)in->consumed;break;
                case SC_L:*va_arg(a,long*)=(long)in->consumed;break;
                case SC_LL:*va_arg(a,long long*)=(long long)in->consumed;break;
                case SC_J:*va_arg(a,intmax_t*)=(intmax_t)in->consumed;break;
                case SC_Z:*va_arg(a,ssize_t*)=(ssize_t)in->consumed;break;
                case SC_T:*va_arg(a,ptrdiff_t*)=(ptrdiff_t)in->consumed;break;
                default:*va_arg(a,int*)=(int)in->consumed;break;
                }
            }
            completed++;continue;
        }
        if(conv=='c'||conv=='s'||conv=='['){
            if(len!=SC_DEF){errno=ENOSYS;break;}
            unsigned char set[256]={0};
            int invert=0;
            if(conv=='['){
                if(*fmt=='^'){invert=1;fmt++;}
                if(*fmt==']'){set[(unsigned char)*fmt++]=1;}
                while(*fmt&&*fmt!=']'){
                    unsigned lo=(unsigned char)*fmt++;
                    set[lo]=1;
                    if(*fmt=='-'&&fmt[1]&&fmt[1]!=']'&&
                       (unsigned char)fmt[1]>=lo){
                        unsigned hi=(unsigned char)fmt[1];fmt+=2;
                        for(unsigned j=lo;j<=hi;j++)set[j]=1;
                    }
                }
                if(*fmt!=']'){errno=EINVAL;break;}
                fmt++;
            }
            if(conv=='s')scan_space(in);
            if(conv=='c'&&!has_width)width=1;
            char *dest=suppress?0:va_arg(a,char*);
            size_t count=0;
            while(count<width){
                int c=scan_peek(in);
                if(c==EOF)break;
                if(conv=='s'&&isspace(c))break;
                if(conv=='['&&(!!set[c]==invert))break;
                scan_take(in);
                if(dest)dest[count]=(char)c;
                count++;
            }
            if(!count||(conv=='c'&&count<width)){
                if(scan_peek(in)==EOF)input_failure=1;
                break;
            }
            if(dest&&conv!='c')dest[count]=0;
            if(!suppress)assigned++;
            completed++;continue;
        }
        if(conv!='d'&&conv!='i'&&conv!='u'&&conv!='o'&&
           conv!='x'&&conv!='X'&&conv!='p'){
            errno=ENOSYS;break;
        }
        if(len==SC_CAP){errno=EINVAL;break;}
        scan_space(in);
        int c=scan_peek(in);
        if(c==EOF){input_failure=1;break;}
        int negative=c=='-';
        if(c=='+'||c=='-'){scan_take(in);width--;}
        unsigned base=conv=='o'?8:(conv=='x'||conv=='X'||conv=='p')?16:conv=='i'?0:10;
        uintmax_t value=0;int digits=0;
        if(width&&scan_peek(in)=='0'&&(base==0||base==16)){
            scan_take(in);width--;digits=1;
            if(width&&(scan_peek(in)=='x'||scan_peek(in)=='X')){
                scan_take(in);width--;base=16;digits=0;
            }else if(!base)base=8;
        }
        if(!base)base=10;
        while(width){
            int d=scan_digit(scan_peek(in));
            if(d<0||(unsigned)d>=base)break;
            scan_take(in);width--;digits=1;
            value=value*base+(unsigned)d;
        }
        if(!digits)break;
        if(negative)value=(uintmax_t)0-value;
        if(!suppress){
            if(conv=='p')*va_arg(a,void**)=(void*)(uintptr_t)value;
            else if(conv=='d'||conv=='i'){
                switch(len){
                case SC_HH:*va_arg(a,signed char*)=(signed char)value;break;
                case SC_H:*va_arg(a,short*)=(short)value;break;
                case SC_L:*va_arg(a,long*)=(long)value;break;
                case SC_LL:*va_arg(a,long long*)=(long long)value;break;
                case SC_J:*va_arg(a,intmax_t*)=(intmax_t)value;break;
                case SC_Z:*va_arg(a,ssize_t*)=(ssize_t)value;break;
                case SC_T:*va_arg(a,ptrdiff_t*)=(ptrdiff_t)value;break;
                default:*va_arg(a,int*)=(int)value;break;
                }
            }else{
                switch(len){
                case SC_HH:*va_arg(a,unsigned char*)=(unsigned char)value;break;
                case SC_H:*va_arg(a,unsigned short*)=(unsigned short)value;break;
                case SC_L:*va_arg(a,unsigned long*)=(unsigned long)value;break;
                case SC_LL:*va_arg(a,unsigned long long*)=(unsigned long long)value;break;
                case SC_J:*va_arg(a,uintmax_t*)=value;break;
                case SC_Z:case SC_T:*va_arg(a,size_t*)=(size_t)value;break;
                default:*va_arg(a,unsigned int*)=(unsigned int)value;break;
                }
            }
            assigned++;
        }
        completed++;
    }
    if(in->file&&in->look>=0)(void)ungetc(in->look,in->file);
    va_end(a);
    return input_failure&&!completed?EOF:assigned;
}
int vsscanf(const char *s,const char *fmt,va_list a){
    struct scan_input in={.str=(const unsigned char*)s,.look=-2};
    return scan_format(&in,fmt,a);
}
int vfscanf(FILE *f,const char *fmt,va_list a){
    struct scan_input in={.file=f,.look=-2};return scan_format(&in,fmt,a);
}
int vscanf(const char *fmt,va_list a){return vfscanf(stdin,fmt,a);}
int sscanf(const char *s,const char *fmt,...){
    va_list a;va_start(a,fmt);int r=vsscanf(s,fmt,a);va_end(a);return r;
}
int fscanf(FILE *f,const char *fmt,...){
    va_list a;va_start(a,fmt);int r=vfscanf(f,fmt,a);va_end(a);return r;
}
int scanf(const char *fmt,...){
    va_list a;va_start(a,fmt);int r=vscanf(fmt,a);va_end(a);return r;
}

/* The current native locale is stateless and maps one unsigned byte per
 * character. This does not implement general multibyte stream orientation. */
wint_t fputwc(wchar_t wc,FILE *f){
    char byte;
    if(wctomb(&byte,wc)<0){f->error=1;return WEOF;}
    return fputc((unsigned char)byte,f)==EOF?WEOF:(wint_t)wc;
}
wint_t putwc(wchar_t wc,FILE *f){return fputwc(wc,f);}
wint_t putwchar(wchar_t wc){return fputwc(wc,stdout);}
wint_t fgetwc(FILE *f){int c=fgetc(f);return c==EOF?WEOF:(wint_t)(unsigned char)c;}
wint_t getwc(FILE *f){return fgetwc(f);}
wint_t getwchar(void){return fgetwc(stdin);}
