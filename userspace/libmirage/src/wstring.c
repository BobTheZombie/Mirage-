/* Native wchar_t memory and string primitives. Independent of byte encoding. */
#include <wchar.h>
#include <wctype.h>
#include <stdlib.h>
#include <stdint.h>
#include <errno.h>
#include <string.h>

wchar_t *wmemcpy(wchar_t *d,const wchar_t *s,size_t n){
    for(size_t i=0;i<n;i++)d[i]=s[i];
    return d;
}
wchar_t *wmempcpy(wchar_t *d,const wchar_t *s,size_t n){
    wmemcpy(d,s,n);return d+n;
}
wchar_t *wmemmove(wchar_t *d,const wchar_t *s,size_t n){
    if((uintptr_t)d>(uintptr_t)s){
        for(size_t i=n;i>0;i--)d[i-1]=s[i-1];
    }else{
        for(size_t i=0;i<n;i++)d[i]=s[i];
    }
    return d;
}
wchar_t *wmemset(wchar_t *d,wchar_t c,size_t n){
    for(size_t i=0;i<n;i++)d[i]=c;
    return d;
}
static int order(wchar_t a,wchar_t b){return (a>b)-(a<b);}
int wmemcmp(const wchar_t *a,const wchar_t *b,size_t n){
    for(size_t i=0;i<n;i++)if(a[i]!=b[i])return order(a[i],b[i]);
    return 0;
}
wchar_t *wmemchr(const wchar_t *s,wchar_t c,size_t n){
    for(size_t i=0;i<n;i++)if(s[i]==c)return (wchar_t *)(s+i);
    return NULL;
}
size_t wcslen(const wchar_t *s){
    const wchar_t *p=s;while(*p)++p;return (size_t)(p-s);
}
size_t wcsnlen(const wchar_t *s,size_t n){
    size_t i=0;while(i<n&&s[i])++i;return i;
}
wchar_t *wcpcpy(wchar_t *d,const wchar_t *s){
    while((*d=*s)!=0){++d;++s;}
    return d;
}
wchar_t *wcscpy(wchar_t *d,const wchar_t *s){
    wcpcpy(d,s);return d;
}
wchar_t *wcpncpy(wchar_t *d,const wchar_t *s,size_t n){
    size_t i=0;while(i<n&&s[i]){d[i]=s[i];++i;}
    size_t end=i;while(i<n)d[i++]=0;
    return d+end;
}
wchar_t *wcsncpy(wchar_t *d,const wchar_t *s,size_t n){
    wcpncpy(d,s,n);return d;
}
wchar_t *wcscat(wchar_t *d,const wchar_t *s){
    wcpcpy(d+wcslen(d),s);return d;
}
wchar_t *wcsncat(wchar_t *d,const wchar_t *s,size_t n){
    wchar_t *p=d+wcslen(d);
    size_t i=0;while(i<n&&s[i]){p[i]=s[i];++i;}p[i]=0;return d;
}
int wcscmp(const wchar_t *a,const wchar_t *b){
    while(*a&&*a==*b){++a;++b;}return order(*a,*b);
}
int wcsncmp(const wchar_t *a,const wchar_t *b,size_t n){
    for(size_t i=0;i<n;i++){
        if(a[i]!=b[i])return order(a[i],b[i]);
        if(!a[i])break;
    }
    return 0;
}
int wcscasecmp(const wchar_t *a,const wchar_t *b){
    for(;;++a,++b){
        wint_t x=towlower((wint_t)*a),y=towlower((wint_t)*b);
        if(x!=y)return (x>y)-(x<y);
        if(!*a||!*b)return 0;
    }
}
int wcsncasecmp(const wchar_t *a,const wchar_t *b,size_t n){
    for(size_t i=0;i<n;i++){
        wint_t x=towlower((wint_t)a[i]),y=towlower((wint_t)b[i]);
        if(x!=y)return (x>y)-(x<y);
        if(!a[i]||!b[i])break;
    }
    return 0;
}
wchar_t *wcschr(const wchar_t *s,wchar_t c){
    while(*s!=c){if(!*s)return NULL;++s;}return (wchar_t *)s;
}
wchar_t *wcsrchr(const wchar_t *s,wchar_t c){
    const wchar_t *last=NULL;
    do{if(*s==c)last=s;}while(*s++);
    return (wchar_t *)last;
}
wchar_t *wcschrnul(const wchar_t *s,wchar_t c){
    while(*s&&*s!=c)++s;
    return (wchar_t *)s;
}
wchar_t *wcsstr(const wchar_t *s,const wchar_t *needle){
    size_t n=wcslen(needle);if(!n)return (wchar_t *)s;
    for(;*s;++s)if(*s==*needle&&!wcsncmp(s,needle,n))return (wchar_t *)s;
    return NULL;
}
wchar_t *wcspbrk(const wchar_t *s,const wchar_t *accept){
    for(;*s;++s)if(wcschr(accept,*s))return (wchar_t *)s;
    return NULL;
}
size_t wcsspn(const wchar_t *s,const wchar_t *accept){
    size_t n=0;while(s[n]&&wcschr(accept,s[n]))++n;return n;
}
size_t wcscspn(const wchar_t *s,const wchar_t *reject){
    size_t n=0;while(s[n]&&!wcschr(reject,s[n]))++n;return n;
}
wchar_t *wcstok(wchar_t *s,const wchar_t *delim,wchar_t **save){
    if(!s)s=*save;
    if(!s)return NULL;
    s+=wcsspn(s,delim);
    if(!*s){*save=NULL;return NULL;}
    wchar_t *end=s+wcscspn(s,delim);
    if(*end){*end=0;*save=end+1;}else *save=NULL;
    return s;
}
wchar_t *wcsdup(const wchar_t *s){
    size_t n=wcslen(s);
    if(n>=SIZE_MAX/sizeof(wchar_t)){errno=ENOMEM;return NULL;}
    wchar_t *d=malloc((n+1)*sizeof *d);
    return d?wmemcpy(d,s,n+1):NULL;
}
