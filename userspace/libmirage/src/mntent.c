/* Read-only mount table reader for native ISO deployments.
 * Never inspect the host's mounts or fabricate runtime filesystem counters. */
#include <mntent.h>
#include <errno.h>
#include <stdlib.h>
#include <string.h>
#include <limits.h>
static int ws(char c){return c==' '||c=='\t'||c=='\r'||c=='\n';}
static char *token(char **cursor){
    char *p=*cursor;
    while(ws(*p))++p;
    if(!*p||*p=='#'){*cursor=p;return 0;}
    char *start=p;
    while(*p&&!ws(*p))++p;
    if(*p)*p++=0;
    *cursor=p;return start;
}
static void unescape(char *s){
    char *d=s;
    while(*s){
        if(*s=='\\'&&s[1]&&s[2]&&s[3]){
            if(!strncmp(s+1,"040",3)){*d++=' ';s+=4;continue;}
            if(!strncmp(s+1,"011",3)){*d++='\t';s+=4;continue;}
            if(!strncmp(s+1,"012",3)){*d++='\n';s+=4;continue;}
            if(!strncmp(s+1,"134",3)){*d++='\\';s+=4;continue;}
        }
        *d++=*s++;
    }
    *d=0;
}
static int field_int(char *s,int *out){
    if(!s){*out=0;return 1;}
    char *end;long n=strtol(s,&end,10);
    if(*end||n<0||n>INT_MAX)return 0;
    *out=(int)n;return 1;
}
FILE *setmntent(const char *path,const char *mode){
    if(!mode||strcmp(mode,"r")){errno=EROFS;return 0;}
    return fopen(path,"r");
}
struct mntent *getmntent_r(FILE *f,struct mntent *entry,char *buf,int len){
    if(!f||!entry||!buf||len<2){errno=EINVAL;return 0;}
    while(fgets(buf,len,f)){
        size_t n=strlen(buf);
        if(n==(size_t)len-1&&buf[n-1]!='\n'){
            int c=fgetc(f);
            if(c!=EOF&&c!='\n'){
                do{c=fgetc(f);}while(c!=EOF&&c!='\n');
                errno=ERANGE;return 0;
            }
            if(ferror(f))return 0;
        }
        char *p=buf;
        char *a=token(&p),*b=token(&p),*c=token(&p),*d=token(&p);
        if(!a||!b||!c||!d)continue;
        char *freq=token(&p),*pass=token(&p);
        int fi,pi;
        if(!field_int(freq,&fi)||!field_int(pass,&pi))continue;
        unescape(a);unescape(b);unescape(c);unescape(d);
        *entry=(struct mntent){a,b,c,d,fi,pi};
        return entry;
    }
    return 0;
}
struct mntent *getmntent(FILE *f){
    static struct mntent entry;
    static char buf[1024];
    return getmntent_r(f,&entry,buf,sizeof buf);
}
int endmntent(FILE *f){if(f)(void)fclose(f);return 1;}
char *hasmntopt(const struct mntent *entry,const char *opt){
    if(!entry||!entry->mnt_opts||!opt||!*opt)return 0;
    size_t len=strlen(opt);
    char *p=entry->mnt_opts;
    while(*p){
        char *end=strchr(p,',');
        size_t n=end?(size_t)(end-p):strlen(p);
        if(n>=len&&!strncmp(p,opt,len)&&(n==len||p[len]=='='))return p;
        if(!end)break;
        p=end+1;
    }
    return 0;
}
