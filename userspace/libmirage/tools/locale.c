#include <locale.h>
#include <langinfo.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
extern const char *__mirage_unicode_version(void);
int main(int argc,char **argv){
    if(argc==2&&(!strcmp(argv[1],"-a")||!strcmp(argv[1],"--all-locales"))){
        puts("C\nC.UTF-8\nen_US.UTF-8\nPOSIX");return 0;
    }
    if(argc==2&&!strcmp(argv[1],"--unicode-version")){
        puts(__mirage_unicode_version());return 0;
    }
    if(!setlocale(LC_ALL,"")){
        fprintf(stderr,"locale: unsupported environment locale\n");return 1;
    }
    if(argc==2&&!strcmp(argv[1],"charmap")){puts(nl_langinfo(CODESET));return 0;}
    if(argc!=1){fprintf(stderr,"usage: locale [-a|charmap|--unicode-version]\n");return 2;}
    const char *lang=getenv("LANG"),*all=getenv("LC_ALL");
    const char *names[]={"LC_CTYPE","LC_NUMERIC","LC_TIME","LC_COLLATE","LC_MONETARY","LC_MESSAGES"};
    printf("LANG=%s\n",lang?lang:"");
    for(int i=0;i<LC_ALL;i++)printf("%s=%s\n",names[i],setlocale(i,NULL));
    printf("LC_ALL=%s\n",all?all:"");return 0;
}
