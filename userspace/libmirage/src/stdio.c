#include <stdio.h>
#include <stdio_ext.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <fcntl.h>
#include <errno.h>
#include <limits.h>
#include <stdint.h>
#include <stddef.h>
enum { STREAM_IDLE, STREAM_READ, STREAM_WRITE };
struct __mirage_FILE {
    int fd, eof, error, dynamic, pushback;
    int access, direction;
    unsigned char pushed_byte;
    unsigned char *buffer;
    size_t capacity,position,end;
    int owns_buffer,started;
};
static FILE streams[3]={
    {.fd=0,.pushback=EOF,.access=O_RDONLY},
    {.fd=1,.pushback=EOF,.access=O_WRONLY},
    {.fd=2,.pushback=EOF,.access=O_WRONLY}
};
FILE *stdin=&streams[0],*stdout=&streams[1],*stderr=&streams[2];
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
    return f;
}
FILE *fopen(const char *p,const char *m){int flags=mode_flags(m);if(flags<0){errno=EINVAL;return 0;}int fd=open(p,flags,0666);if(fd<0)return 0;FILE *f=fdopen(fd,m);if(!f){int e=errno;close(fd);errno=e;}return f;}
static size_t unread(FILE *f){return f->end-f->position+(f->pushback!=EOF);}
static void discard_input(FILE *f){f->position=f->end=0;f->pushback=EOF;}
int setvbuf(FILE *f,char *buf,int mode,size_t n){
    if(!f||f->fd<0){errno=EBADF;return -1;}
    if(f->started){errno=EINVAL;return -1;}
    if(mode!=_IOFBF&&mode!=_IOLBF&&mode!=_IONBF){errno=EINVAL;return -1;}
    /* Explicit opt-in full buffering for read-only streams.
       Output and line buffering are not implemented yet. */
    if(mode!=_IONBF&&(mode!=_IOFBF||f->access!=O_RDONLY)){errno=ENOTSUP;return -1;}
    unsigned char *p=0;int owned=0;
    if(mode==_IOFBF){
        if(!n||n>=(size_t)LONG_MAX){errno=EINVAL;return -1;}
        p=(unsigned char *)buf;
        if(!p){p=malloc(n);if(!p)return -1;owned=1;}
    }
    if(f->owns_buffer&&f->buffer!=p)free(f->buffer);
    else if(f->owns_buffer&&f->buffer==p)owned=1;
    f->buffer=p;f->capacity=p?n:0;f->owns_buffer=owned;
    discard_input(f);
    return 0;
}
void setbuf(FILE *f,char *buf){(void)setvbuf(f,buf,buf?_IOFBF:_IONBF,buf?BUFSIZ:0);}
int fclose(FILE *f){
    if(!f||f->fd<0){errno=EBADF;return EOF;}
    int r=close(f->fd),saved=errno;
    f->fd=-1;if(f->owns_buffer)free(f->buffer);
    f->buffer=0;f->capacity=0;f->owns_buffer=0;discard_input(f);
    if(f->dynamic)free(f);
    errno=saved;return r;
}
/* Reassociate an existing stream, including stdin/stdout/stderr.
 * Closing the old descriptor before open also permits reopening at the
 * descriptor limit. No output buffering exists; fflush attempts to
 * restore the logical input offset before dropping the old stream. */
FILE *freopen(const char *path,const char *mode,FILE *f){
    if(!f||f->fd<0){errno=EBADF;return NULL;}
    int flags=mode_flags(mode);
    int oldfd=f->fd,dynamic=f->dynamic;
    (void)fflush(f);
    (void)close(oldfd);
    if(f->owns_buffer)free(f->buffer);
    *f=(FILE){.fd=-1,.dynamic=dynamic,.pushback=EOF};
    int error;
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
    *f=(FILE){.fd=oldfd,.dynamic=dynamic,.pushback=EOF,.access=flags&O_ACCMODE};
    return f;
fail:
    if(dynamic)free(f);
    errno=error;
    return NULL;
}
int fflush(FILE *f){
    /* There is no output buffer. For seekable input, discard read-ahead
       and ungetc while restoring the logical file offset. Nonseekable
       input retains unread bytes; POSIX does not require input flush there. */
    if(!f)return 0;
    if(f->fd<0){errno=EBADF;return EOF;}
    size_t pending=unread(f);
    if(pending){
        int saved=errno;
        if(lseek(f->fd,-(off_t)pending,SEEK_CUR)<0){
            if(errno==ESPIPE){errno=saved;return 0;}
            return EOF;
        }
        discard_input(f);
    }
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
size_t __fpending(FILE *f){(void)f;return 0;}
size_t __fbufsize(FILE *f){return f->capacity;}
int __flbf(FILE *f){(void)f;return 0;}
size_t __freadahead(FILE *f){return unread(f);}
const char *__freadptr(FILE *f,size_t *n){
    if(f->pushback!=EOF){*n=1;return (const char *)&f->pushed_byte;}
    *n=f->end-f->position;
    return *n?(const char *)f->buffer+f->position:0;
}
void __freadptrinc(FILE *f,size_t n){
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
size_t fwrite(const void *p,size_t s,size_t n,FILE *f){if(!s||!n)return 0;f->started=1;if(!__fwritable(f)){errno=EBADF;f->error=1;return 0;}if(f->pushback!=EOF&&fflush(f)==EOF){f->error=1;return 0;}if(f->pushback!=EOF){errno=ESPIPE;f->error=1;return 0;}f->direction=STREAM_WRITE;if(n>SIZE_MAX/s){errno=EOVERFLOW;f->error=1;return 0;}size_t k=0,total=s*n;while(k<total){ssize_t r=write(f->fd,(const char*)p+k,total-k);if(r<=0){if(!r)errno=EIO;f->error=1;break;}k+=(size_t)r;}return k/s;}
int fgetc(FILE *f){unsigned char c;return fread(&c,1,1,f)==1?c:EOF;}
int ungetc(int c,FILE *f){
    if(c==EOF||f->pushback!=EOF||!__freadable(f))return EOF;
    f->pushed_byte=(unsigned char)c;f->pushback=f->pushed_byte;
    f->started=1;f->direction=STREAM_READ;f->eof=0;return f->pushback;
}
int fputc(int c,FILE *f){unsigned char b=(unsigned char)c;return fwrite(&b,1,1,f)==1?b:EOF;}
int getchar(void){return fgetc(stdin);}
int putchar(int c){return fputc(c,stdout);}
char *fgets(char *p,int n,FILE *f){if(n<=0){errno=EINVAL;return 0;}int i=0;while(i<n-1){int c=fgetc(f);if(c==EOF)break;p[i++]=(char)c;if(c=='\n')break;}p[i]=0;return i||n==1?p:0;}
int fputs(const char *s,FILE *f){size_t n=strlen(s);return fwrite(s,1,n,f)==n?0:EOF;}
int puts(const char *s){return fputs(s,stdout)==EOF||fputc('\n',stdout)==EOF?EOF:0;}
int fseeko(FILE *f,off_t o,int w){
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
    size_t pending=unread(f);
    if((unsigned long)o<pending){errno=EINVAL;return -1;}
    return o-(off_t)pending;
}
int fseek(FILE *f,long o,int w){return fseeko(f,o,w);}
long ftell(FILE *f){return ftello(f);}
void rewind(FILE *f){(void)fseek(f,0,SEEK_SET);clearerr(f);}
void perror(const char *s){int e=errno;if(s&&*s){fputs(s,stderr);fputs(": ",stderr);}fputs(strerror(e),stderr);fputc('\n',stderr);errno=e;}
/* Shared integer/string formatter. Floating point and wide conversions
 * remain explicit ENOTSUP until their ABI and locale support are ready. */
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
