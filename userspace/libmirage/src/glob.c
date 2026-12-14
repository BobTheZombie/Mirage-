/* POSIX pathname expansion for Mirage's native C locale and VFS. */
#include <glob.h>
#include <fnmatch.h>
#include <dirent.h>
#include <sys/stat.h>
#include <errno.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <limits.h>

struct walk {glob_t *g;int flags;int (*err)(const char *,int);};

void globfree(glob_t *g){
    if(!g)return;
    if(g->gl_pathv){
        for(size_t i=0;i<g->gl_pathc;i++)free(g->gl_pathv[g->gl_offs+i]);
        free(g->gl_pathv);
    }
    g->gl_pathv=0;g->gl_pathc=0;g->gl_offs=0;g->gl_flags=0;
}
static int failure(struct walk *w,const char *p,int e){
    if(e==ENOENT||e==ENOTDIR)return 0;
    if((w->err&&w->err(p,e))||(w->flags&GLOB_ERR)){errno=e;return GLOB_ABORTED;}
    return 0;
}
static int add(struct walk *w,const char *p,int mark){
    glob_t *g=w->g;size_t n=strlen(p);
    if(g->gl_offs>SIZE_MAX/sizeof(char *)-2||
       g->gl_pathc>SIZE_MAX/sizeof(char *)-g->gl_offs-2)return GLOB_NOSPACE;
    char *s=malloc(n+(mark?2:1));if(!s)return GLOB_NOSPACE;
    memcpy(s,p,n);
    if(mark)s[n++]='/';
    s[n]=0;
    size_t i=g->gl_offs+g->gl_pathc;
    char **v=realloc(g->gl_pathv,(i+2)*sizeof *v);
    if(!v){free(s);return GLOB_NOSPACE;}
    if(!g->gl_pathv)for(size_t j=0;j<g->gl_offs;j++)v[j]=0;
    v[i]=s;v[i+1]=0;g->gl_pathv=v;++g->gl_pathc;return 0;
}
static int magic(const char *s,int flags){
    for(;*s;s++){
        if(*s=='\\'&&!(flags&GLOB_NOESCAPE)&&s[1]){++s;continue;}
        if(*s=='*'||*s=='?'||*s=='[')return 1;
    }
    return 0;
}
static int join(char *out,const char *base,const char *name){
    size_t a=strlen(base),b=strlen(name);
    int sep=a&&base[a-1]!='/';
    if(a+b+(size_t)sep>=PATH_MAX){errno=ENAMETOOLONG;return -1;}
    memcpy(out,base,a);if(sep)out[a++]='/';
    memcpy(out+a,name,b+1);return 0;
}
static int expand(struct walk *w,const char *base,const char *pattern,int trailing){
    if(!*pattern){
        struct stat st;
        if(!*base)return 0;
        if(lstat(base,&st)<0)return failure(w,base,errno);
        int dir=S_ISDIR(st.st_mode);
        if(S_ISLNK(st.st_mode)&&(trailing||(w->flags&GLOB_MARK))){
            struct stat target;if(stat(base,&target)==0)dir=S_ISDIR(target.st_mode);
        }
        if(trailing&&!dir)return 0;
        return add(w,base,dir&&(trailing||(w->flags&GLOB_MARK))&&base[strlen(base)-1]!='/');
    }
    const char *end=strchr(pattern,'/');
    size_t n=end?(size_t)(end-pattern):strlen(pattern);
    if(n>=PATH_MAX){errno=ENAMETOOLONG;return GLOB_ABORTED;}
    char part[PATH_MAX],path[PATH_MAX];
    memcpy(part,pattern,n);part[n]=0;
    const char *rest=pattern+n;
    while(*rest=='/')++rest;
    if(!magic(part,w->flags)){
        char literal[PATH_MAX];size_t j=0;
        for(size_t i=0;i<n;i++){
            if(part[i]=='\\'&&!(w->flags&GLOB_NOESCAPE)){
                if(i+1==n)return 0;
                ++i;
            }
            literal[j++]=part[i];
        }
        literal[j]=0;
        if(join(path,base,literal)<0)return failure(w,base,errno);
        return expand(w,path,rest,trailing);
    }
    w->g->gl_flags|=GLOB_MAGCHAR;
    const char *dir=*base?base:".";
    DIR *d=opendir(dir);
    if(!d)return failure(w,dir,errno);
    int rc=0;
    int matchflags=(w->flags&GLOB_NOESCAPE?FNM_NOESCAPE:0)|
        (w->flags&GLOB_PERIOD?0:FNM_PERIOD);
    for(;;){
        errno=0;struct dirent *ent=readdir(d);
        if(!ent){if(errno)rc=failure(w,dir,errno);break;}
        /* Do not synthesize traversal through dot entries for wildcards. */
        if(!strcmp(ent->d_name,".")||!strcmp(ent->d_name,".."))continue;
        if(fnmatch(part,ent->d_name,matchflags))continue;
        if(join(path,base,ent->d_name)<0)rc=failure(w,base,errno);
        else rc=expand(w,path,rest,trailing);
        if(rc)break;
    }
    int saved=errno;closedir(d);errno=saved;return rc;
}
static int compare(const void *a,const void *b){
    return strcoll(*(const char *const *)a,*(const char *const *)b);
}
int glob(const char *pattern,int flags,int (*err)(const char *,int),glob_t *g){
    const int supported=GLOB_ERR|GLOB_MARK|GLOB_NOSORT|GLOB_DOOFFS|
        GLOB_NOCHECK|GLOB_APPEND|GLOB_NOESCAPE|GLOB_PERIOD;
    if(!g||!pattern||(flags&~supported)){errno=EINVAL;return GLOB_ABORTED;}
    if(!(flags&GLOB_APPEND)){
        if(!(flags&GLOB_DOOFFS))g->gl_offs=0;
        g->gl_pathc=0;g->gl_pathv=0;g->gl_flags=flags;
    }
    size_t first=g->gl_pathc,n=strlen(pattern);
    if(n>=PATH_MAX){errno=ENAMETOOLONG;return GLOB_ABORTED;}
    struct walk w={g,flags,err};
    const char *p=pattern,*base="";
    if(*p=='/'){base="/";while(*p=='/')++p;}
    int rc=expand(&w,base,p,n&&pattern[n-1]=='/');
    if(!rc&&g->gl_pathc==first){
        if(flags&GLOB_NOCHECK)rc=add(&w,pattern,0);
        else rc=GLOB_NOMATCH;
    }
    if(rc&&rc!=GLOB_NOMATCH){
        /* Preserve any prior GLOB_APPEND results, discard this call's partial matches. */
        while(g->gl_pathc>first)free(g->gl_pathv[g->gl_offs+--g->gl_pathc]);
        if(g->gl_pathv)g->gl_pathv[g->gl_offs+first]=0;
        if(!(flags&GLOB_APPEND)){free(g->gl_pathv);g->gl_pathv=0;}
    }
    if(!rc&&!(flags&GLOB_NOSORT)&&g->gl_pathc>first)
        qsort(g->gl_pathv+g->gl_offs+first,g->gl_pathc-first,sizeof(char *),compare);
    return rc;
}
