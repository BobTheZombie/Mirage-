#include <locale.h>
#include <langinfo.h>
#include <errno.h>
#include <limits.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>
#include <wctype.h>
#include <ctype.h>
#include <stdint.h>
static char c_locale[]="C",empty[]="",dot[]=".";
char *setlocale(int category,const char *name){
    if(category<LC_CTYPE || category>LC_ALL)return 0;
    if(!name)return c_locale;
    if(!*name){
        static const char *const vars[]={"LC_CTYPE","LC_NUMERIC","LC_TIME","LC_COLLATE","LC_MONETARY","LC_MESSAGES"};
        name=getenv("LC_ALL");
        if(!name||!*name){
            if(category==LC_ALL){
                const char *lang=getenv("LANG");
                for(unsigned i=0;i<sizeof(vars)/sizeof(vars[0]);i++){
                    const char *v=getenv(vars[i]);if(!v||!*v)v=lang;
                    if(v&&*v&&strcmp(v,"C")&&strcmp(v,"POSIX"))return 0;
                }
                return c_locale;
            }
            name=getenv(vars[category]);
            if(!name||!*name)name=getenv("LANG");
        }
        if(!name||!*name)return c_locale;
    }
    return !strcmp(name,"C")||!strcmp(name,"POSIX")?c_locale:0;
}
struct lconv *localeconv(void){
    static struct lconv c={dot,empty,empty,empty,empty,empty,empty,empty,empty,empty,
        CHAR_MAX,CHAR_MAX,CHAR_MAX,CHAR_MAX,CHAR_MAX,CHAR_MAX,CHAR_MAX,CHAR_MAX,
        CHAR_MAX,CHAR_MAX,CHAR_MAX,CHAR_MAX,CHAR_MAX,CHAR_MAX};
    return &c;
}

/* C/POSIX only: one byte per character, with the same unsigned-byte
 * mapping as the private TRE locale adapter. No shift state or UTF-8. */
int wctomb(char *s,wchar_t wc){
    if(!s)return 0;
    if((uintmax_t)wc>UCHAR_MAX){errno=EILSEQ;return -1;}
    *(unsigned char *)s=(unsigned char)wc;
    return 1;
}

/* All byte values are valid in Mirage's stateless bootstrap C locale.
 * Never read or write a byte when the corresponding bound is zero. */
int mbtowc(wchar_t *out,const char *s,size_t n){
    if(!s)return 0;
    if(!n){errno=EILSEQ;return -1;}
    unsigned char c=(unsigned char)*s;
    if(out)*out=(wchar_t)c;
    return c?1:0;
}
int mblen(const char *s,size_t n){return mbtowc(NULL,s,n);}
size_t mbrtowc(wchar_t *out,const char *s,size_t n,mbstate_t *ps){
    if(!s){if(ps)ps->state=0;return 0;}
    if(!n)return (size_t)-2;
    if(ps)ps->state=0;
    return (size_t)mbtowc(out,s,n);
}
size_t mbrlen(const char *s,size_t n,mbstate_t *ps){
    return mbrtowc(NULL,s,n,ps);
}
size_t wcrtomb(char *s,wchar_t wc,mbstate_t *ps){
    if(ps)ps->state=0;
    if(!s)return 1;
    int result=wctomb(s,wc);
    return result<0?(size_t)-1:(size_t)result;
}
int mbsinit(const mbstate_t *ps){return !ps||ps->state==0;}
size_t mbsrtowcs(wchar_t *dst,const char **src,size_t n,mbstate_t *ps){
    const char *s=*src;
    size_t count=0;
    while(!dst||count<n){
        wchar_t wc=(unsigned char)*s;
        if(dst)dst[count]=wc;
        if(!wc){
            if(dst){*src=NULL;if(ps)ps->state=0;}
            return count;
        }
        ++s;++count;
    }
    *src=s;
    if(ps)ps->state=0;
    return count;
}
size_t wcsrtombs(char *dst,const wchar_t **src,size_t n,mbstate_t *ps){
    const wchar_t *s=*src;
    size_t count=0;
    while(!dst||count<n){
        char byte;
        if(wctomb(&byte,*s)<0){
            if(dst)*src=s;
            return (size_t)-1;
        }
        if(dst)dst[count]=byte;
        if(!byte){
            if(dst){*src=NULL;if(ps)ps->state=0;}
            return count;
        }
        ++s;++count;
    }
    *src=s;
    if(ps)ps->state=0;
    return count;
}
size_t mbstowcs(wchar_t *dst,const char *src,size_t n){
    return mbsrtowcs(dst,&src,n,NULL);
}
size_t wcstombs(char *dst,const wchar_t *src,size_t n){
    return wcsrtombs(dst,&src,n,NULL);
}
size_t wcslen(const wchar_t *s){
    const wchar_t *p=s;
    while(*p)++p;
    return (size_t)(p-s);
}
wint_t btowc(int c){
    return c>=0&&c<=UCHAR_MAX?(wint_t)c:WEOF;
}
int wctob(wint_t c){
    return c<=UCHAR_MAX?(int)c:-1;
}

/* Match the existing C/POSIX byte-classification tables. WEOF and wide
 * values outside ASCII are never passed to the narrow ctype functions. */
#define WC_CLASS(name) int isw##name(wint_t c){return c<=127u?is##name((int)c):0;}
WC_CLASS(alnum)
WC_CLASS(alpha)
WC_CLASS(blank)
WC_CLASS(cntrl)
WC_CLASS(digit)
WC_CLASS(graph)
WC_CLASS(lower)
WC_CLASS(print)
WC_CLASS(punct)
WC_CLASS(space)
WC_CLASS(upper)
WC_CLASS(xdigit)
#undef WC_CLASS
wint_t towlower(wint_t c){return c<=127u?(wint_t)tolower((int)c):c;}
wint_t towupper(wint_t c){return c<=127u?(wint_t)toupper((int)c):c;}
static const struct {const char *name;int (*test)(wint_t);} wide_classes[]={
    {"alnum",iswalnum},{"alpha",iswalpha},{"blank",iswblank},
    {"cntrl",iswcntrl},{"digit",iswdigit},{"graph",iswgraph},
    {"lower",iswlower},{"print",iswprint},{"punct",iswpunct},
    {"space",iswspace},{"upper",iswupper},{"xdigit",iswxdigit}
};
wctype_t wctype(const char *name){
    for(size_t i=0;i<sizeof wide_classes/sizeof wide_classes[0];i++)
        if(!strcmp(name,wide_classes[i].name))return i+1;
    return 0;
}
int iswctype(wint_t c,wctype_t type){
    return type&&type<=sizeof wide_classes/sizeof wide_classes[0]?wide_classes[type-1].test(c):0;
}
wctrans_t wctrans(const char *name){
    if(!strcmp(name,"tolower"))return 1;
    if(!strcmp(name,"toupper"))return 2;
    return 0;
}
wint_t towctrans(wint_t c,wctrans_t type){return type==1?towlower(c):type==2?towupper(c):c;}

size_t wcsnlen(const wchar_t *s,size_t n){size_t i=0;while(i<n&&s[i])i++;return i;}
wchar_t *wmemcpy(wchar_t *d,const wchar_t *s,size_t n){for(size_t i=0;i<n;i++)d[i]=s[i];return d;}
wchar_t *wmemmove(wchar_t *d,const wchar_t *s,size_t n){
    if((uintptr_t)d<=(uintptr_t)s){for(size_t i=0;i<n;i++)d[i]=s[i];}
    else while(n){--n;d[n]=s[n];}
    return d;
}
wchar_t *wmemset(wchar_t *d,wchar_t c,size_t n){for(size_t i=0;i<n;i++)d[i]=c;return d;}
wchar_t *wmemchr(const wchar_t *s,wchar_t c,size_t n){for(size_t i=0;i<n;i++)if(s[i]==c)return (wchar_t *)(s+i);return NULL;}
int wmemcmp(const wchar_t *a,const wchar_t *b,size_t n){
    for(size_t i=0;i<n;i++)if(a[i]!=b[i])return a[i]<b[i]?-1:1;
    return 0;
}
wchar_t *wcscpy(wchar_t *d,const wchar_t *s){return wmemcpy(d,s,wcslen(s)+1);}
wchar_t *wcsncpy(wchar_t *d,const wchar_t *s,size_t n){
    size_t i=wcsnlen(s,n);wmemcpy(d,s,i);wmemset(d+i,0,n-i);return d;
}
wchar_t *wcscat(wchar_t *d,const wchar_t *s){wcscpy(d+wcslen(d),s);return d;}
wchar_t *wcsncat(wchar_t *d,const wchar_t *s,size_t n){
    size_t k=wcslen(d),i=wcsnlen(s,n);wmemcpy(d+k,s,i);d[k+i]=0;return d;
}
int wcsncmp(const wchar_t *a,const wchar_t *b,size_t n){
    while(n--){if(*a!=*b)return *a<*b?-1:1;if(!*a)return 0;a++;b++;}
    return 0;
}
int wcscmp(const wchar_t *a,const wchar_t *b){
    while(*a&&*a==*b){a++;b++;}return *a<*b?-1:*a>*b?1:0;
}
wchar_t *wcschr(const wchar_t *s,wchar_t c){do{if(*s==c)return (wchar_t *)s;}while(*s++);return NULL;}
wchar_t *wcsrchr(const wchar_t *s,wchar_t c){const wchar_t *last=NULL;do{if(*s==c)last=s;}while(*s++);return (wchar_t *)last;}
wchar_t *wcsstr(const wchar_t *s,const wchar_t *needle){
    size_t n=wcslen(needle);if(!n)return (wchar_t *)s;
    for(;*s;s++)if(!wcsncmp(s,needle,n))return (wchar_t *)s;
    return NULL;
}
int wcscoll(const wchar_t *a,const wchar_t *b){return wcscmp(a,b);}
size_t wcsxfrm(wchar_t *d,const wchar_t *s,size_t n){
    size_t len=wcslen(s);if(n)wmemcpy(d,s,len<n?len+1:n);return len;
}
int wcwidth(wchar_t c){return !c?0:iswprint((wint_t)c)?1:-1;}
int wcswidth(const wchar_t *s,size_t n){
    int total=0;
    for(size_t i=0;i<n&&s[i];i++){
        int width=wcwidth(s[i]);if(width<0||total>INT_MAX-width)return -1;total+=width;
    }
    return total;
}

/* C/POSIX locale metadata. The existing bootstrap conversion routines
 * preserve high bytes as individual code units; no UTF-8 locale exists. */
char *nl_langinfo(nl_item item){
    static const char *const days[]={"Sunday","Monday","Tuesday","Wednesday","Thursday","Friday","Saturday"};
    static const char *const abdays[]={"Sun","Mon","Tue","Wed","Thu","Fri","Sat"};
    static const char *const months[]={"January","February","March","April","May","June","July","August","September","October","November","December"};
    static const char *const abmonths[]={"Jan","Feb","Mar","Apr","May","Jun","Jul","Aug","Sep","Oct","Nov","Dec"};
    if(item>=DAY_1&&item<=DAY_7)return (char *)days[item-DAY_1];
    if(item>=ABDAY_1&&item<=ABDAY_7)return (char *)abdays[item-ABDAY_1];
    if(item>=MON_1&&item<=MON_12)return (char *)months[item-MON_1];
    if(item>=ABMON_1&&item<=ABMON_12)return (char *)abmonths[item-ABMON_1];
    switch(item){
    case CODESET:return "ANSI_X3.4-1968";
    case D_T_FMT:return "%a %b %e %T %Y";
    case D_FMT:return "%m/%d/%y";
    case T_FMT:return "%H:%M:%S";
    case T_FMT_AMPM:return "%I:%M:%S %p";
    case AM_STR:return "AM";
    case PM_STR:return "PM";
    case RADIXCHAR:return localeconv()->decimal_point;
    case THOUSEP:return localeconv()->thousands_sep;
    case YESEXPR:return "^[yY]";
    case NOEXPR:return "^[nN]";
    case YESSTR:return "yes";
    case NOSTR:return "no";
    case ERA:case ERA_D_FMT:case ERA_D_T_FMT:case ERA_T_FMT:
    case ALT_DIGITS:case CRNCYSTR:default:return empty;
    }
}

static int wide_digit(wchar_t c){
    if(c>=L'0'&&c<=L'9')return c-L'0';
    if(c>=L'a'&&c<=L'z')return c-L'a'+10;
    if(c>=L'A'&&c<=L'Z')return c-L'A'+10;
    return -1;
}
long wcstol(const wchar_t *s,wchar_t **end,int base){
    const wchar_t *original=s;
    if(end)*end=(wchar_t *)original;
    if(base!=0&&(base<2||base>36)){errno=EINVAL;return 0;}
    while(iswspace((wint_t)*s))s++;
    int neg=*s==L'-';
    if(*s==L'+'||*s==L'-')s++;
    if((base==0||base==16)&&s[0]==L'0'&&(s[1]==L'x'||s[1]==L'X')
       &&wide_digit(s[2])>=0&&wide_digit(s[2])<16){base=16;s+=2;}
    if(base==0)base=*s==L'0'?8:10;
    unsigned long limit=(unsigned long)LONG_MAX+(unsigned)neg,value=0;
    int any=0,overflow=0,digit;
    while((digit=wide_digit(*s))>=0&&digit<base){
        any=1;
        if(value>(limit-(unsigned)digit)/(unsigned)base)overflow=1;
        else if(!overflow)value=value*(unsigned)base+(unsigned)digit;
        s++;
    }
    if(!any)return 0;
    if(end)*end=(wchar_t *)s;
    if(overflow){errno=ERANGE;return neg?LONG_MIN:LONG_MAX;}
    if(neg)return value==(unsigned long)LONG_MAX+1?LONG_MIN:-(long)value;
    return (long)value;
}
wchar_t *wcstok(wchar_t *s,const wchar_t *delim,wchar_t **state){
    if(!s)s=*state;
    if(!s)return NULL;
    while(*s&&wcschr(delim,*s))s++;
    if(!*s){*state=NULL;return NULL;}
    wchar_t *token=s;
    while(*s&&!wcschr(delim,*s))s++;
    if(*s){*s++=0;*state=s;}else *state=NULL;
    return token;
}
