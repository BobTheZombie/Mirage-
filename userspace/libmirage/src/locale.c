#include <locale.h>
#include <langinfo.h>
#include <errno.h>
#include <limits.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>
#include <wctype.h>
#include <ctype.h>
#include <mirage/tls.h>

/* Process-wide locale selection; C is the mandatory startup locale. */
enum { LOC_C, LOC_UTF8, LOC_US };
static unsigned int selected;
static char names[][12]={"C","C.UTF-8","en_US.UTF-8"};
static const char *const categories[]={"LC_CTYPE","LC_NUMERIC","LC_TIME","LC_COLLATE","LC_MONETARY","LC_MESSAGES"};
static char mixed[160],empty[]="",dot[]=".",comma[]=",",group3[]="\3",
    usd[]="USD ",dollar[]="$",minus[]="-";
static unsigned loc(unsigned bits,int category){return (bits>>(category*2))&3U;}
static unsigned snapshot(void){return __atomic_load_n(&selected,__ATOMIC_ACQUIRE);}
static int utf8(void){return loc(snapshot(),LC_CTYPE)!=LOC_C;}
size_t __mirage_mb_cur_max(void){return utf8()?4:1;}
static int lookup(const char *s){
    if(!strcmp(s,"C")||!strcmp(s,"POSIX"))return LOC_C;
    if(!strcasecmp(s,"C.UTF-8")||!strcasecmp(s,"C.utf8")||
       !strcasecmp(s,"UTF-8")||!strcasecmp(s,"UTF8"))return LOC_UTF8;
    if(!strcasecmp(s,"en_US.UTF-8")||!strcasecmp(s,"en_US.utf8")||
       !strcasecmp(s,"en_US-utf8")||!strcasecmp(s,"en_US-utf-8"))return LOC_US;
    return -1;
}
static const char *environment(int category){
    const char *s=getenv("LC_ALL");
    if(!s||!*s)s=getenv(categories[category]);
    if(!s||!*s)s=getenv("LANG");
    return s&&*s?s:"C";
}
static char *query(unsigned bits,int category){
    if(category!=LC_ALL)return names[loc(bits,category)];
    unsigned first=loc(bits,0);
    int i=1;for(;i<LC_ALL;i++)if(loc(bits,i)!=first)break;
    if(i==LC_ALL)return names[first];
    mixed[0]=0;
    for(i=0;i<LC_ALL;i++){
        if(i)strcat(mixed,";");
        strcat(mixed,categories[i]);strcat(mixed,"=");strcat(mixed,names[loc(bits,i)]);
    }
    return mixed;
}
char *setlocale(int category,const char *name){
    if(category<LC_CTYPE||category>LC_ALL)return NULL;
    unsigned bits=snapshot(),next=bits;
    if(!name)return query(bits,category);
    if(category==LC_ALL){
        if(!*name){
            next=0;
            for(int i=0;i<LC_ALL;i++){
                int value=lookup(environment(i));if(value<0)return NULL;
                next|=(unsigned)value<<(2*i);
            }
        }else if(strchr(name,'=')){
            /* Round-trip the composite returned for a mixed LC_ALL. */
            const char *p=name;next=0;
            for(int i=0;i<LC_ALL;i++){
                size_t len=strlen(categories[i]);
                if(strncmp(p,categories[i],len)||p[len]!='=')return NULL;
                p+=len+1;
                const char *end=strchr(p,';');
                size_t n=end?(size_t)(end-p):strlen(p);
                char value[32];if(n>=sizeof value)return NULL;
                memcpy(value,p,n);value[n]=0;
                int id=lookup(value);if(id<0)return NULL;
                next|=(unsigned)id<<(2*i);
                if(i+1<LC_ALL){if(!end)return NULL;p=end+1;}
                else if(end)return NULL;
            }
        }else{
            int value=lookup(name);if(value<0)return NULL;
            next=0;for(int i=0;i<LC_ALL;i++)next|=(unsigned)value<<(2*i);
        }
    }else{
        int value=lookup(*name?name:environment(category));
        if(value<0)return NULL;
        next=(bits&~(3U<<(2*category)))|((unsigned)value<<(2*category));
    }
    __atomic_store_n(&selected,next,__ATOMIC_RELEASE);
    return query(next,category);
}
struct lconv *localeconv(void){
    static struct lconv c;
    unsigned bits=snapshot();
    int numeric=loc(bits,LC_NUMERIC)==LOC_US,mon=loc(bits,LC_MONETARY)==LOC_US;
    c=(struct lconv){dot,numeric?comma:empty,numeric?group3:empty,
        mon?usd:empty,mon?dollar:empty,mon?dot:empty,mon?comma:empty,
        mon?group3:empty,empty,mon?minus:empty,
        mon?2:CHAR_MAX,mon?2:CHAR_MAX,mon?1:CHAR_MAX,mon?0:CHAR_MAX,
        mon?1:CHAR_MAX,mon?0:CHAR_MAX,mon?1:CHAR_MAX,mon?1:CHAR_MAX,
        mon?1:CHAR_MAX,mon?1:CHAR_MAX,mon?1:CHAR_MAX,mon?1:CHAR_MAX,
        mon?1:CHAR_MAX,mon?1:CHAR_MAX};
    return &c;
}
int __mirage_locale_is_us(int category){return loc(snapshot(),category)==LOC_US;}

/* Packed state: scalar in bits 0..20, remaining bytes in 21..22,
 * initial sequence length minus one in 23..24. No pointers in mbstate_t. */
#define CP_MASK 0x1fffffU
static size_t invalid(unsigned int *state){*state=0;errno=EILSEQ;return (size_t)-1;}
static size_t decode(wchar_t *out,const char *s,size_t n,unsigned int *state){
    if(!s){*state=0;return 0;}
    if(!n)return (size_t)-2;
    if(!utf8()){
        /* Preserve Mirage's historical byte-preserving C locale. */
        if(*state)return invalid(state);
        unsigned char c=(unsigned char)*s;
        if(out)*out=(wchar_t)c;
        return c?1:0;
    }
    unsigned packed=*state,cp=packed&CP_MASK,remaining=(packed>>21)&3,
        total=((packed>>23)&3)+1;
    size_t i=0;
    if(!remaining){
        unsigned char b=(unsigned char)s[i++];
        if(b<0x80){if(out)*out=(wchar_t)b;*state=0;return b?1:0;}
        if(b>=0xc2&&b<=0xdf){cp=b&0x1f;total=2;}
        else if(b>=0xe0&&b<=0xef){cp=b&0xf;total=3;}
        else if(b>=0xf0&&b<=0xf4){cp=b&7;total=4;}
        else return invalid(state);
        remaining=total-1;
    }
    while(remaining&&i<n){
        unsigned char b=(unsigned char)s[i++];
        if((b&0xc0)!=0x80)return invalid(state);
        if(remaining==total-1){
            if((total==3&&cp==0&&b<0xa0)||(total==3&&cp==13&&b>=0xa0)||
               (total==4&&cp==0&&b<0x90)||(total==4&&cp==4&&b>=0x90))
                return invalid(state);
        }
        cp=(cp<<6)|(b&0x3f);--remaining;
    }
    if(remaining){*state=cp|(remaining<<21)|((total-1)<<23);return (size_t)-2;}
    *state=0;
    if(cp>0x10ffff||(cp>=0xd800&&cp<=0xdfff))return invalid(state);
    if(out)*out=(wchar_t)cp;
    return i;
}
static size_t encode(char *s,wchar_t wc){
    unsigned long cp=(unsigned long)wc;
    if(!utf8()){
        if(cp>UCHAR_MAX){errno=EILSEQ;return (size_t)-1;}
        s[0]=(char)cp;return 1;
    }
    if(cp>0x10ffff||(cp>=0xd800&&cp<=0xdfff)){errno=EILSEQ;return (size_t)-1;}
    if(cp<0x80){s[0]=(char)cp;return 1;}
    if(cp<0x800){s[0]=(char)(0xc0|(cp>>6));s[1]=(char)(0x80|(cp&63));return 2;}
    if(cp<0x10000){s[0]=(char)(0xe0|(cp>>12));s[1]=(char)(0x80|((cp>>6)&63));s[2]=(char)(0x80|(cp&63));return 3;}
    s[0]=(char)(0xf0|(cp>>18));s[1]=(char)(0x80|((cp>>12)&63));
    s[2]=(char)(0x80|((cp>>6)&63));s[3]=(char)(0x80|(cp&63));return 4;
}
size_t mbrtowc(wchar_t *out,const char *s,size_t n,mbstate_t *ps){
    return decode(out,s,n,ps?&ps->state:&__mirage_tls_current()->mb_read_state);
}
size_t mbrlen(const char *s,size_t n,mbstate_t *ps){
    return decode(NULL,s,n,ps?&ps->state:&__mirage_tls_current()->mb_length_state);
}
int mbtowc(wchar_t *out,const char *s,size_t n){
    unsigned state=0;if(!s)return 0;
    size_t r=decode(out,s,n,&state);
    if(r==(size_t)-2){errno=EILSEQ;return -1;}
    return r==(size_t)-1?-1:(int)r;
}
int mblen(const char *s,size_t n){return mbtowc(NULL,s,n);}
int wctomb(char *s,wchar_t wc){
    if(!s)return 0;
    size_t r=encode(s,wc);return r==(size_t)-1?-1:(int)r;
}
size_t wcrtomb(char *s,wchar_t wc,mbstate_t *ps){
    unsigned *state=ps?&ps->state:&__mirage_tls_current()->mb_write_state;
    if(!s){*state=0;return 1;}
    if(*state)return invalid(state);
    return encode(s,wc);
}
int mbsinit(const mbstate_t *ps){return !ps||!ps->state;}
size_t mbsrtowcs(wchar_t *dst,const char **src,size_t n,mbstate_t *ps){
    unsigned *actual=ps?&ps->state:&__mirage_tls_current()->mb_string_read_state;
    unsigned copy=*actual,*state=dst?actual:&copy;
    const char *s=*src;size_t count=0;
    while(!dst||count<n){
        wchar_t wc;size_t r=decode(&wc,s,MB_LEN_MAX,state);
        if(r==(size_t)-1||r==(size_t)-2){
            if(dst)*src=s;
            errno=EILSEQ;return (size_t)-1;
        }
        if(dst)dst[count]=wc;
        if(!r){if(dst)*src=NULL;return count;}
        s+=r;++count;
    }
    *src=s;return count;
}
size_t wcsrtombs(char *dst,const wchar_t **src,size_t n,mbstate_t *ps){
    unsigned *actual=ps?&ps->state:&__mirage_tls_current()->mb_string_write_state;
    unsigned copy=*actual,*state=dst?actual:&copy;
    const wchar_t *s=*src;size_t count=0;
    if(*state)return invalid(state);
    while(!dst||count<n){
        char bytes[MB_LEN_MAX];size_t r=encode(bytes,*s);
        if(r==(size_t)-1){if(dst)*src=s;return r;}
        if(dst&&r>n-count)break;
        if(dst)memcpy(dst+count,bytes,r);
        if(!*s){if(dst)*src=NULL;return count;}
        count+=r;++s;
    }
    *src=s;return count;
}
size_t mbstowcs(wchar_t *dst,const char *src,size_t n){mbstate_t state={0};return mbsrtowcs(dst,&src,n,&state);}
size_t wcstombs(char *dst,const wchar_t *src,size_t n){mbstate_t state={0};return wcsrtombs(dst,&src,n,&state);}
size_t wcslen(const wchar_t *s){const wchar_t *p=s;while(*p)++p;return (size_t)(p-s);}
wint_t btowc(int c){return c>=0&&c<=(utf8()?127:UCHAR_MAX)?(wint_t)c:WEOF;}
int wctob(wint_t c){return c<=(utf8()?127U:(unsigned)UCHAR_MAX)?(int)c:-1;}

struct unicode_range {unsigned int first,last,flags;};
struct unicode_case {unsigned int from,to;};
#include "unicode-data.h"
const char *__mirage_unicode_version(void){return MIRAGE_UNICODE_VERSION;}
static unsigned properties(wint_t c){
    size_t lo=0,hi=sizeof unicode_ranges/sizeof unicode_ranges[0];
    while(lo<hi){
        size_t mid=lo+(hi-lo)/2;
        if(c<unicode_ranges[mid].first)hi=mid;
        else if(c>unicode_ranges[mid].last)lo=mid+1;
        else return unicode_ranges[mid].flags;
    }
    return 3U<<12;
}
static wint_t case_map(wint_t c,const struct unicode_case *table,size_t n){
    size_t lo=0,hi=n;
    while(lo<hi){size_t mid=lo+(hi-lo)/2;if(c<table[mid].from)hi=mid;
        else if(c>table[mid].from)lo=mid+1;else return table[mid].to;}
    return c;
}
#define WCLASS(name,bit) int isw##name(wint_t c){return utf8()?!!(properties(c)&(1U<<bit)):(c<=UCHAR_MAX&&is##name((int)c));}
WCLASS(alnum,0) WCLASS(alpha,1) WCLASS(blank,2) WCLASS(cntrl,3)
WCLASS(digit,4) WCLASS(graph,5) WCLASS(lower,6) WCLASS(print,7)
WCLASS(punct,8) WCLASS(space,9) WCLASS(upper,10) WCLASS(xdigit,11)
#undef WCLASS
wint_t towlower(wint_t c){return utf8()?case_map(c,unicode_lower,sizeof unicode_lower/sizeof unicode_lower[0]):c<=UCHAR_MAX?(wint_t)tolower((int)c):c;}
wint_t towupper(wint_t c){return utf8()?case_map(c,unicode_upper,sizeof unicode_upper/sizeof unicode_upper[0]):c<=UCHAR_MAX?(wint_t)toupper((int)c):c;}
int wcwidth(wchar_t c){
    if(!c)return 0;
    if(!utf8())return iswprint((wint_t)c)?1:-1;
    unsigned w=properties((wint_t)c)>>12;return w==3?-1:(int)w;
}
int wcswidth(const wchar_t *s,size_t n){
    int total=0;
    while(n--&&*s){int w=wcwidth(*s++);if(w<0||total>INT_MAX-w)return -1;total+=w;}
    return total;
}

static const struct {const char *name;int (*test)(wint_t);} wide_classes[]={
    {"alnum",iswalnum},{"alpha",iswalpha},{"blank",iswblank},
    {"cntrl",iswcntrl},{"digit",iswdigit},{"graph",iswgraph},
    {"lower",iswlower},{"print",iswprint},{"punct",iswpunct},
    {"space",iswspace},{"upper",iswupper},{"xdigit",iswxdigit}
};
#define WCLASS_COUNT (sizeof wide_classes/sizeof wide_classes[0])
wctype_t wctype(const char *name){
    if(name)for(size_t i=0;i<WCLASS_COUNT;i++)
        if(!strcmp(name,wide_classes[i].name))return (wctype_t)(i+1);
    return 0;
}
int iswctype(wint_t c,wctype_t desc){
    return desc&&desc<=WCLASS_COUNT?wide_classes[desc-1].test(c):0;
}
wctrans_t wctrans(const char *name){
    if(name&&!strcmp(name,"tolower"))return 1;
    if(name&&!strcmp(name,"toupper"))return 2;
    return 0;
}
wint_t towctrans(wint_t c,wctrans_t desc){
    return desc==1?towlower(c):desc==2?towupper(c):c;
}

char *nl_langinfo(nl_item item){
    static const char *const days[]={"Sunday","Monday","Tuesday","Wednesday","Thursday","Friday","Saturday"};
    static const char *const abdays[]={"Sun","Mon","Tue","Wed","Thu","Fri","Sat"};
    static const char *const months[]={"January","February","March","April","May","June","July","August","September","October","November","December"};
    static const char *const abmonths[]={"Jan","Feb","Mar","Apr","May","Jun","Jul","Aug","Sep","Oct","Nov","Dec"};
    unsigned bits=snapshot();int us=loc(bits,LC_TIME)==LOC_US;
    if(item>=DAY_1&&item<=DAY_7)return (char *)days[item-DAY_1];
    if(item>=ABDAY_1&&item<=ABDAY_7)return (char *)abdays[item-ABDAY_1];
    if(item>=MON_1&&item<=MON_12)return (char *)months[item-MON_1];
    if(item>=ABMON_1&&item<=ABMON_12)return (char *)abmonths[item-ABMON_1];
    switch(item){
        case CODESET:return loc(bits,LC_CTYPE)==LOC_C?"ANSI_X3.4-1968":"UTF-8";
        case RADIXCHAR:return dot;
        case THOUSEP:return loc(bits,LC_NUMERIC)==LOC_US?comma:empty;
        case D_T_FMT:return us?"%a %d %b %Y %r":"%a %b %e %T %Y";
        case D_FMT:return "%m/%d/%y";
        case T_FMT:return us?"%r":"%H:%M:%S";
        case T_FMT_AMPM:return "%I:%M:%S %p";
        case AM_STR:return "AM";
        case PM_STR:return "PM";
        case YESEXPR:return "^[yY]";
        case NOEXPR:return "^[nN]";
        case YESSTR:return "yes";
        case NOSTR:return "no";
        case CRNCYSTR:return loc(bits,LC_MONETARY)==LOC_US?"-$":empty;
        default:return empty;
    }
}

/* English bootstrap collation: Latin case/accent-insensitive primary
 * weights, with byte-order tie breaking. C and C.UTF-8 retain byte order.
 * Invalid UTF-8 remains sortable after valid Unicode scalars. LC_COLLATE
 * must not depend on LC_CTYPE, so decode directly for this category. */
static unsigned coll_next(const char **input){
    const unsigned char *s=(const unsigned char *)*input;
    while(*s){
        unsigned cp=*s++,n=0,min=0;
        if(cp>=0xc2&&cp<=0xdf){cp&=31;n=1;min=0x80;}
        else if(cp>=0xe0&&cp<=0xef){cp&=15;n=2;min=0x800;}
        else if(cp>=0xf0&&cp<=0xf4){cp&=7;n=3;min=0x10000;}
        else if(cp>=0x80)cp+=0x110000;
        if(n){
            const unsigned char *p=s;
            unsigned i=0;
            while(i<n&&(*p&0xc0)==0x80){cp=(cp<<6)|(*p++&63);++i;}
            if(i==n&&cp>=min&&cp<=0x10ffff&&!(cp>=0xd800&&cp<=0xdfff))s=p;
            else cp=0x110000+s[-1];
        }
        *input=(const char *)s;
        cp=case_map(cp,unicode_collation,sizeof unicode_collation/sizeof unicode_collation[0]);
        if(cp)return cp;
    }
    return 0;
}
int strcoll(const char *a,const char *b){
    if(!__mirage_locale_is_us(LC_COLLATE))return strcmp(a,b);
    const char *p=a,*q=b;
    for(;;){
        unsigned x=coll_next(&p),y=coll_next(&q);
        if(x!=y)return x<y?-1:1;
        if(!x)return strcmp(a,b);
    }
}
static void key_byte(char *dst,size_t n,size_t *len,unsigned byte){
    if(*len<n)dst[*len]=(char)byte;
    ++*len;
}
size_t strxfrm(char *dst,const char *s,size_t n){
    if(!__mirage_locale_is_us(LC_COLLATE)){
        size_t len=strlen(s);
        if(n)memcpy(dst,s,len<n?len+1:n);
        return len;
    }
    const char *p=s;size_t len=0;unsigned cp;
    while((cp=coll_next(&p))!=0){
        key_byte(dst,n,&len,2+((cp>>14)&127));
        key_byte(dst,n,&len,2+((cp>>7)&127));
        key_byte(dst,n,&len,2+(cp&127));
    }
    key_byte(dst,n,&len,1);
    while(*s)key_byte(dst,n,&len,(unsigned char)*s++);
    if(len<n)dst[len]=0;
    return len;
}

/* LC_COLLATE also applies to already-decoded strings, independently of
 * LC_CTYPE. Use the same bootstrap English primary weights as strcoll. */
static unsigned wide_coll_next(const wchar_t **input){
    while(**input){
        unsigned cp=(unsigned)*(*input)++;
        cp=case_map(cp,unicode_collation,sizeof unicode_collation/sizeof unicode_collation[0]);
        if(cp)return cp;
    }
    return 0;
}
int wcscoll(const wchar_t *a,const wchar_t *b){
    if(!__mirage_locale_is_us(LC_COLLATE))return wcscmp(a,b);
    const wchar_t *p=a,*q=b;
    for(;;){
        unsigned x=wide_coll_next(&p),y=wide_coll_next(&q);
        if(x!=y)return x<y?-1:1;
        if(!x)return wcscmp(a,b);
    }
}
static void wide_key(wchar_t *dst,size_t n,size_t *len,wchar_t value){
    if(*len<n)dst[*len]=value;
    ++*len;
}
size_t wcsxfrm(wchar_t *dst,const wchar_t *s,size_t n){
    if(!__mirage_locale_is_us(LC_COLLATE)){
        size_t len=wcslen(s);
        if(n)wmemcpy(dst,s,len<n?len+1:n);
        return len;
    }
    const wchar_t *p=s;size_t len=0;unsigned cp;
    while((cp=wide_coll_next(&p))!=0){
        /* Three positive units preserve all 32-bit primary weights.
         * Reserve 0 for termination and 1 for the primary/tie separator. */
        wide_key(dst,n,&len,(wchar_t)(2+(cp>>22)));
        wide_key(dst,n,&len,(wchar_t)(2+((cp>>11)&2047)));
        wide_key(dst,n,&len,(wchar_t)(2+(cp&2047)));
    }
    wide_key(dst,n,&len,1);
    while(*s)wide_key(dst,n,&len,*s++);
    if(len<n)dst[len]=0;
    return len;
}
