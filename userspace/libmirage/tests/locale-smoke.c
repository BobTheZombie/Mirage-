#include <locale.h>
#include <langinfo.h>
#include <wchar.h>
#include <wctype.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <errno.h>
#include <limits.h>
#include <fnmatch.h>
#include <regex.h>
#include <time.h>
#define CHECK(x) do { if(!(x)){printf("locale-smoke failed line %d\n",__LINE__);return 1;} } while(0)
int main(void){
    CHECK(!strcmp(setlocale(LC_ALL,NULL),"C"));
    CHECK(MB_CUR_MAX==1&&MB_LEN_MAX==4);
    CHECK(!strcmp(nl_langinfo(CODESET),"ANSI_X3.4-1968"));
    CHECK(!strcmp(setlocale(LC_ALL,"C.UTF-8"),"C.UTF-8"));
    CHECK(MB_CUR_MAX==4&&!strcmp(nl_langinfo(CODESET),"UTF-8"));
    wchar_t wc=0;mbstate_t state={0};
    CHECK(mbrtowc(&wc,"\xf0\x9f",2,&state)==(size_t)-2&&!mbsinit(&state));
    CHECK(mbrtowc(&wc,"\x98\x80",2,&state)==2&&wc==0x1f600&&mbsinit(&state));
    char bytes[8]={0};
    CHECK(wcrtomb(bytes,wc,&state)==4&&!memcmp(bytes,"\xf0\x9f\x98\x80",4));
    const char *bad[]={"\xc0\xaf","\xed\xa0\x80","\xf4\x90\x80\x80","\xe0\x80\x80","\x80","\xe2x"};
    for(size_t i=0;i<sizeof bad/sizeof bad[0];i++){
        errno=0;CHECK(mbrtowc(&wc,bad[i],strlen(bad[i]),&state)==(size_t)-1&&errno==EILSEQ);
        CHECK(mbsinit(&state));
    }
    errno=0;CHECK(wcrtomb(bytes,0xd800,&state)==(size_t)-1&&errno==EILSEQ);
    const char *src="A\xc3\xa9\xe4\xb8\xad\xf0\x9f\x98\x80";
    const char *p=src;wchar_t wide[8]={0};
    CHECK(mbsrtowcs(NULL,&p,0,&state)==4&&p==src);
    CHECK(mbsrtowcs(wide,&p,2,&state)==2&&p==src+3&&wide[1]==0xe9);
    CHECK(mbsrtowcs(wide+2,&p,6,&state)==2&&p==NULL&&wide[3]==0x1f600);
    char out[16]={0};const wchar_t *wp=wide;
    CHECK(wcsrtombs(out,&wp,2,&state)==1&&wp==wide+1);
    CHECK(wcsrtombs(out+1,&wp,sizeof out-1,&state)==9&&wp==NULL&&!strcmp(out,src));
    CHECK(iswalpha(0xe9)&&iswupper(0xc9)&&towlower(0xc9)==0xe9);
    CHECK(iswalpha(0x4e2d)&&wcwidth(0x4e2d)==2&&wcwidth(0x301)==0);
    wchar_t ws[16]=L"ab",copy[16];
    CHECK(wcscat(ws,L"\u00e9")==ws&&wcslen(ws)==3&&ws[2]==0xe9);
    CHECK(wmemcpy(copy,ws,4)==copy&&!wcscmp(copy,ws));
    CHECK(wmempcpy(copy,ws,4)==copy+4);
    CHECK(wmemmove(copy+1,copy,4)==copy+1&&!wcscmp(copy+1,ws));
    CHECK(wmemmove(copy,copy+1,4)==copy&&!wcscmp(copy,ws));
    CHECK(wmemset(copy,L'x',4)==copy&&wmemchr(copy,L'x',4)==copy);
    CHECK(wcpncpy(copy,L"ab",5)==copy+2&&!copy[4]);
    CHECK(!wcscasecmp(L"\u00c9",L"\u00e9"));
    CHECK(wcsstr(ws,L"b\u00e9")==ws+1);
    wchar_t tokens[]=L"a,,b",*cursor=NULL;
    CHECK(!wcscmp(wcstok(tokens,L",",&cursor),L"a"));
    CHECK(!wcscmp(wcstok(NULL,L",",&cursor),L"b"));
    CHECK(!wcstok(NULL,L",",&cursor));
    CHECK(!fnmatch("?.txt","\xc3\xa9.txt",0));
    CHECK(!fnmatch("\xc3\x89*","\xc3\xa9x",FNM_CASEFOLD));
    regex_t re;regmatch_t match;
    CHECK(!regcomp(&re,"^[[:alpha:]]+$",REG_EXTENDED));
    CHECK(!regexec(&re,"\xc3\xa9\xe4\xb8\xad",1,&match,0)&&match.rm_eo==5);
    regfree(&re);
    CHECK(!strcmp(setlocale(LC_ALL,"en_US-utf8"),"en_US.UTF-8"));
    CHECK(!strcmp(localeconv()->thousands_sep,",")&&!strcmp(localeconv()->currency_symbol,"$"));
    CHECK(strcoll("\xc3\xa9","z")<0);
    CHECK(wcscoll(L"\u00e9",L"z")<0);
    wchar_t ka[64],kb[64];
    size_t klen=wcsxfrm(NULL,L"\u00e9",0);
    CHECK(klen==wcsxfrm(ka,L"\u00e9",64)&&klen<64);
    CHECK(wcsxfrm(kb,L"z",64)<64&&wcscmp(ka,kb)<0);
    CHECK(wcscoll(L"a",L"A")>0);
    CHECK(wcsxfrm(ka,L"a",64)<64&&wcsxfrm(kb,L"A",64)<64&&wcscmp(ka,kb)>0);
    CHECK(setlocale(LC_COLLATE,"C")&&wcscoll(L"\u00e9",L"z")>0);
    CHECK(wcsxfrm(ka,L"abc",64)==3&&!wcscmp(ka,L"abc"));
    CHECK(setlocale(LC_COLLATE,"en_US.UTF-8"));
    char a[64],b[64];
    CHECK(strxfrm(a,"\xc3\xa9",sizeof a)<sizeof a&&strxfrm(b,"z",sizeof b)<sizeof b&&strcmp(a,b)<0);
    CHECK(setlocale(LC_NUMERIC,"C")&&!strcmp(localeconv()->thousands_sep,""));
    char saved[160];strcpy(saved,setlocale(LC_ALL,NULL));
    CHECK(setlocale(LC_ALL,"C")&&setlocale(LC_ALL,saved));
    CHECK(!strcmp(setlocale(LC_CTYPE,NULL),"en_US.UTF-8")&&!strcmp(setlocale(LC_NUMERIC,NULL),"C"));
    CHECK(!setlocale(LC_ALL,"not-a-locale")&&MB_CUR_MAX==4);
    CHECK(!setenv("LANG","en_US.UTF-8",1)&&!setenv("LC_ALL","C",1));
    CHECK(setlocale(LC_ALL,"")&&MB_CUR_MAX==1);
    CHECK(!unsetenv("LC_ALL")&&!setenv("LC_CTYPE","C.UTF-8",1));
    CHECK(setlocale(LC_ALL,"")&&MB_CUR_MAX==4);
    CHECK(!strcmp(setlocale(LC_CTYPE,NULL),"C.UTF-8"));
    CHECK(setlocale(LC_ALL,"C")&&MB_CUR_MAX==1);
    puts("native C and UTF-8 locale smoke PASS");
    return 0;
}
