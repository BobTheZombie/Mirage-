/* Native pathname matching: byte-preserving C and Unicode UTF-8 locales. */
#include <fnmatch.h>
#include <ctype.h>
#include <string.h>
#include <stdlib.h>
#include <wchar.h>
#include <wctype.h>
#include <limits.h>
#include <stdint.h>

static wint_t fold(wint_t c,int flags){return flags&FNM_CASEFOLD?towlower(c):c;}
static int cls(const wchar_t *s,size_t n,wint_t c){
#define CLASS(name) do { const char *a=#name;size_t i=0;while(i<n&&a[i]&&s[i]==(wchar_t)a[i])++i;if(i==n&&!a[i])return isw##name(c); } while(0)
    CLASS(alnum); CLASS(alpha); CLASS(blank); CLASS(cntrl); CLASS(digit);
    CLASS(graph); CLASS(lower); CLASS(print); CLASS(punct); CLASS(space);
    CLASS(upper); CLASS(xdigit);
#undef CLASS
    return 0;
}
/* Return -1 for malformed bracket expressions (literal '['). */
static int bracket(const wchar_t **pattern,wint_t c,int flags){
    const wchar_t *p=*pattern+1;
    int neg=*p=='!'||*p=='^',hit=0,first=1;
    if(neg)++p;
    for(;*p;++p){
        if(*p==']'&&!first){*pattern=p+1;return neg?!hit:hit;}
        first=0;
        if(p[0]=='['&&p[1]==':'){
            const wchar_t *end=p+2;while(*end&&!(end[0]==':'&&end[1]==']'))++end;
            if(*end){hit|=!!cls(p+2,(size_t)(end-p-2),c);p=end+1;continue;}
        }
        if(*p=='\\'&&!(flags&FNM_NOESCAPE)&&p[1])++p;
        wint_t lo=fold((wint_t)*p,flags);
        if(p[1]=='-'&&p[2]&&p[2]!=']'){
            p+=2;
            if(*p=='\\'&&!(flags&FNM_NOESCAPE)&&p[1])++p;
            wint_t hi=fold((wint_t)*p,flags);
            wint_t v=fold(c,flags);
            hit|=v>=lo&&v<=hi;
        }else hit|=lo==fold(c,flags);
    }
    return -1;
}

static int match(const wchar_t *p,const wchar_t *s,int flags){
    const wchar_t *start=s,*star=0,*retry=0;
    while(1){
        int leading=(flags&FNM_PERIOD)&&*s=='.'&&
            (s==start||((flags&FNM_PATHNAME)&&s[-1]=='/'));
        int blocked=leading||((flags&FNM_PATHNAME)&&*s=='/');
        if(*p=='*'&&!leading){
            while(*p=='*')++p;
            star=p;retry=s;continue;
        }
        if(!*p&&(!*s||((flags&FNM_LEADING_DIR)&&*s=='/')))return 0;
        if(*s&&*p){
            const wchar_t *next=p+1;
            int ok=0;
            if(*p=='?')ok=!blocked;
            else if(*p=='['&&!blocked){
                next=p;
                int b=bracket(&next,(wint_t)*s,flags);
                if(b<0){next=p+1;ok=*s=='[';}else ok=b;
            }else if(*p=='\\'&&!(flags&FNM_NOESCAPE)){
                if(p[1]){ok=fold((wint_t)p[1],flags)==fold((wint_t)*s,flags);next=p+2;}
            }else if(*p!='['&&*p!='*')
                ok=fold((wint_t)*p,flags)==fold((wint_t)*s,flags);
            if(ok){p=next;++s;continue;}
        }
        if(!star||!*retry||((flags&FNM_PATHNAME)&&*retry=='/')||
           ((flags&FNM_PERIOD)&&*retry=='.'&&
            (retry==start||((flags&FNM_PATHNAME)&&retry[-1]=='/'))))
            return FNM_NOMATCH;
        s=++retry;p=star;
    }
}

/* Allocate at most one wchar_t per input byte. Invalid UTF-8 path bytes
 * remain matchable as opaque units outside Unicode's scalar range. */
static wchar_t *wide_path(const char *s){
    size_t n=strlen(s);
    if(n>=SIZE_MAX/sizeof(wchar_t))return NULL;
    wchar_t *w=malloc((n+1)*sizeof *w);if(!w)return NULL;
    size_t i=0;
    while(*s){
        wchar_t ch;int count=mbtowc(&ch,s,MB_LEN_MAX);
        if(count<0){ch=(wchar_t)(0x110000+(unsigned char)*s);count=1;}
        w[i++]=ch;s+=count;
    }
    w[i]=0;return w;
}
int fnmatch(const char *p,const char *s,int flags){
    wchar_t *pattern=wide_path(p),*name=wide_path(s);
    if(!pattern||!name){free(pattern);free(name);return FNM_NOMATCH;}
    int result=match(pattern,name,flags);
    free(pattern);free(name);return result;
}
