#include <locale.h>
#include <errno.h>
#include <limits.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>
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

/* Mirage's C/POSIX locale shares its byte classification with ctype.
 * Reject WEOF and out-of-range wide characters before narrowing. */
#include <ctype.h>
#include <wctype.h>
#define WCLASS(name) int isw##name(wint_t c){return c<=UCHAR_MAX && is##name((int)c);}
WCLASS(alnum) WCLASS(alpha) WCLASS(blank) WCLASS(cntrl)
WCLASS(digit) WCLASS(graph) WCLASS(lower) WCLASS(print)
WCLASS(punct) WCLASS(space) WCLASS(upper) WCLASS(xdigit)
#undef WCLASS
wint_t towlower(wint_t c){return c<=UCHAR_MAX?(wint_t)tolower((int)c):c;}
wint_t towupper(wint_t c){return c<=UCHAR_MAX?(wint_t)toupper((int)c):c;}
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
