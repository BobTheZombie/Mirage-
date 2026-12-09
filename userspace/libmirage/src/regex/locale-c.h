/* Private single-byte C-locale adapter for TRE. No public wide-char ABI. */
#ifndef MIRAGE_TRE_LOCALE_C
#define MIRAGE_TRE_LOCALE_C
#include <stddef.h>
#include <stdint.h>
#include <ctype.h>
#include <string.h>
#include <limits.h>
typedef unsigned int wint_t;
typedef unsigned int wctype_t;
typedef struct { unsigned int state; } mbstate_t;
#define RE_DUP_MAX 255
static inline int mbtowc(wchar_t *out,const char *s,size_t n){
    if(!s)return 0;
    if(!n)return -1;
    unsigned char c=(unsigned char)*s;
    if(c>=128)return -1;
    if(out)*out=c;
    return c?1:0;
}
static inline size_t wcslen(const wchar_t *s){const wchar_t *p=s;while(*p)++p;return (size_t)(p-s);}
#define WC_FN(name) static inline int isw##name(wint_t c){return c<128 && is##name((int)c);}
WC_FN(alnum) WC_FN(alpha) WC_FN(blank) WC_FN(cntrl) WC_FN(digit) WC_FN(graph)
WC_FN(lower) WC_FN(print) WC_FN(punct) WC_FN(space) WC_FN(upper) WC_FN(xdigit)
#undef WC_FN
static inline wint_t towlower(wint_t c){return c<128?(wint_t)tolower((int)c):c;}
static inline wint_t towupper(wint_t c){return c<128?(wint_t)toupper((int)c):c;}
static inline wctype_t wctype(const char *s){
    const char *names[]={"alnum","alpha","blank","cntrl","digit","graph","lower","print","punct","space","upper","xdigit"};
    for(unsigned i=0;i<12;i++)if(!strcmp(names[i],s))return i+1;
    return 0;
}
static inline int iswctype(wint_t c,wctype_t t){
    switch(t){case 1:return iswalnum(c);case 2:return iswalpha(c);case 3:return iswblank(c);case 4:return iswcntrl(c);case 5:return iswdigit(c);case 6:return iswgraph(c);case 7:return iswlower(c);case 8:return iswprint(c);case 9:return iswpunct(c);case 10:return iswspace(c);case 11:return iswupper(c);case 12:return iswxdigit(c);default:return 0;}
}
#endif
