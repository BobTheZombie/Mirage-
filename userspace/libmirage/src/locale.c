#include <locale.h>
#include <errno.h>
#include <limits.h>
#include <stdlib.h>
#include <string.h>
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
