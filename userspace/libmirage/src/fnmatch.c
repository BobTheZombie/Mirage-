/* Native C-locale fnmatch; no host libc or filesystem dependencies. */
#include <fnmatch.h>
#include <ctype.h>
#include <string.h>

static int fold(int c,int flags){return flags&FNM_CASEFOLD?tolower(c):c;}
static int cls(const char *s,size_t n,int c){
#define CLASS(name) if(n==sizeof(#name)-1&&!memcmp(s,#name,n))return is##name(c)
    CLASS(alnum); CLASS(alpha); CLASS(blank); CLASS(cntrl); CLASS(digit);
    CLASS(graph); CLASS(lower); CLASS(print); CLASS(punct); CLASS(space);
    CLASS(upper); CLASS(xdigit);
#undef CLASS
    return 0;
}
/* Return -1 for malformed bracket expressions (literal '['). */
static int bracket(const char **pattern,int c,int flags){
    const char *p=*pattern+1;
    int neg=*p=='!'||*p=='^',hit=0,first=1;
    if(neg)++p;
    for(;*p;++p){
        if(*p==']'&&!first){*pattern=p+1;return neg?!hit:hit;}
        first=0;
        if(p[0]=='['&&p[1]==':'){
            const char *end=strstr(p+2,":]");
            if(end){hit|=!!cls(p+2,(size_t)(end-p-2),c);p=end+1;continue;}
        }
        if(*p=='\\'&&!(flags&FNM_NOESCAPE)&&p[1])++p;
        int lo=fold((unsigned char)*p,flags);
        if(p[1]=='-'&&p[2]&&p[2]!=']'){
            p+=2;
            if(*p=='\\'&&!(flags&FNM_NOESCAPE)&&p[1])++p;
            int hi=fold((unsigned char)*p,flags);
            int v=fold(c,flags);
            hit|=v>=lo&&v<=hi;
        }else hit|=lo==fold(c,flags);
    }
    return -1;
}

int fnmatch(const char *p,const char *s,int flags){
    const char *start=s,*star=0,*retry=0;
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
            const char *next=p+1;
            int ok=0;
            if(*p=='?')ok=!blocked;
            else if(*p=='['&&!blocked){
                next=p;
                int b=bracket(&next,(unsigned char)*s,flags);
                if(b<0){next=p+1;ok=*s=='[';}else ok=b;
            }else if(*p=='\\'&&!(flags&FNM_NOESCAPE)){
                if(p[1]){ok=fold((unsigned char)p[1],flags)==fold((unsigned char)*s,flags);next=p+2;}
            }else if(*p!='['&&*p!='*')
                ok=fold((unsigned char)*p,flags)==fold((unsigned char)*s,flags);
            if(ok){p=next;++s;continue;}
        }
        if(!star||!*retry||((flags&FNM_PATHNAME)&&*retry=='/')||
           ((flags&FNM_PERIOD)&&*retry=='.'&&
            (retry==start||((flags&FNM_PATHNAME)&&retry[-1]=='/'))))
            return FNM_NOMATCH;
        s=++retry;p=star;
    }
}
