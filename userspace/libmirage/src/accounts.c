/* Read-only guest account database. No host NSS or authentication. */
#include <pwd.h>
#include <grp.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include <stdint.h>
#include <limits.h>
#include <unistd.h>

static int split(char *s,char **fields,size_t count){
    if(!*s||*s=='#')return 0;
    for(size_t i=0;i<count;i++){
        fields[i]=s;
        char *p=strchr(s,':');
        if(i+1==count)return !p;
        if(!p)return 0;
        *p=0;s=p+1;
    }
    return 0;
}
static int id(const char *s,unsigned *out){
    if(!*s)return 0;
    unsigned n=0;
    for(;*s;s++){
        if(*s<'0'||*s>'9')return 0;
        unsigned d=(unsigned)(*s-'0');
        if(n>(UINT_MAX-d)/10)return 0;
        n=n*10+d;
    }
    *out=n;return 1;
}
static int next_line(FILE *f,char **line,size_t *cap){
    errno=0;
    ssize_t n=getline(line,cap,f);
    if(n<0)return feof(f)?0:-(errno?errno:EIO);
    while(n>0&&((*line)[n-1]=='\n'||(*line)[n-1]=='\r'))(*line)[--n]=0;
    return 1;
}
static char *copystr(char **buf,size_t *left,const char *s){
    size_t n=strlen(s)+1;
    if(n>*left)return 0;
    char *p=*buf;memcpy(p,s,n);*buf+=n;*left-=n;return p;
}
static int passwd_scan(FILE *f,const char *name,uid_t uid,int any,
                       struct passwd *out,char *buf,size_t len,struct passwd **res){
    char *line=0;size_t cap=0;int rc;
    *res=0;
    while((rc=next_line(f,&line,&cap))>0){
        char *a[7];unsigned u,g;
        if(!split(line,a,7)||!*a[0]||!id(a[2],&u)||!id(a[3],&g))continue;
        if(!any&&(name?strcmp(name,a[0])!=0:uid!=u))continue;
        struct passwd p={.pw_uid=u,.pw_gid=g};
        p.pw_name=copystr(&buf,&len,a[0]);p.pw_passwd=copystr(&buf,&len,a[1]);
        p.pw_gecos=copystr(&buf,&len,a[4]);p.pw_dir=copystr(&buf,&len,a[5]);
        p.pw_shell=copystr(&buf,&len,a[6]);
        if(!p.pw_name||!p.pw_passwd||!p.pw_gecos||!p.pw_dir||!p.pw_shell){rc=-ERANGE;break;}
        *out=p;*res=out;rc=0;break;
    }
    free(line);return rc<0?-rc:0;
}
static int group_scan(FILE *f,const char *name,gid_t gid,int any,
                      struct group *out,char *buf,size_t len,struct group **res){
    char *line=0;size_t cap=0;int rc;
    *res=0;
    while((rc=next_line(f,&line,&cap))>0){
        char *a[4];unsigned g;
        if(!split(line,a,4)||!*a[0]||!id(a[2],&g))continue;
        if(!any&&(name?strcmp(name,a[0])!=0:gid!=g))continue;
        size_t count=0;
        if(*a[3]){
            count=1;
            for(char *p=a[3];*p;p++)if(*p==',')++count;
        }
        size_t pad=(size_t)(-(uintptr_t)buf)&(_Alignof(char *)-1);
        if(pad>len||count>=((len-pad)/sizeof(char *))){rc=-ERANGE;break;}
        char **mem=(char **)(buf+pad);
        size_t bytes=(count+1)*sizeof *mem;
        buf+=pad+bytes;len-=pad+bytes;
        struct group gr={.gr_gid=g,.gr_mem=mem};
        gr.gr_name=copystr(&buf,&len,a[0]);gr.gr_passwd=copystr(&buf,&len,a[1]);
        if(!gr.gr_name||!gr.gr_passwd){rc=-ERANGE;break;}
        char *p=a[3];size_t n=0;
        while(*p){
            char *end=strchr(p,',');if(end)*end=0;
            if(*p){
                mem[n]=copystr(&buf,&len,p);
                if(!mem[n]){rc=-ERANGE;break;}
                ++n;
            }
            if(!end)break;
            p=end+1;
        }
        if(rc<0)break;
        mem[n]=0;*out=gr;*res=out;rc=0;break;
    }
    free(line);return rc<0?-rc:0;
}
static int passwd_lookup(const char *name,uid_t uid,struct passwd *out,char *buf,size_t len,struct passwd **res){
    *res=0;int saved=errno;
    FILE *f=fopen("/etc/passwd","r");if(!f){int e=errno;errno=saved;return e;}
    int r=passwd_scan(f,name,uid,0,out,buf,len,res);
    if(fclose(f)<0&&!r){r=errno;*res=0;}errno=saved;return r;
}
static int group_lookup(const char *name,gid_t gid,struct group *out,char *buf,size_t len,struct group **res){
    *res=0;int saved=errno;
    FILE *f=fopen("/etc/group","r");if(!f){int e=errno;errno=saved;return e;}
    int r=group_scan(f,name,gid,0,out,buf,len,res);
    if(fclose(f)<0&&!r){r=errno;*res=0;}errno=saved;return r;
}
int getpwnam_r(const char *n,struct passwd *p,char *b,size_t l,struct passwd **r){return passwd_lookup(n,0,p,b,l,r);}
int getpwuid_r(uid_t u,struct passwd *p,char *b,size_t l,struct passwd **r){return passwd_lookup(0,u,p,b,l,r);}
int getgrnam_r(const char *n,struct group *g,char *b,size_t l,struct group **r){return group_lookup(n,0,g,b,l,r);}
int getgrgid_r(gid_t i,struct group *g,char *b,size_t l,struct group **r){return group_lookup(0,i,g,b,l,r);}
static struct passwd pw;
static struct group gr;
static char pbuf[4096],gbuf[4096];
static FILE *pfile,*gfile;
struct passwd *getpwnam(const char *n){struct passwd *r;int e=getpwnam_r(n,&pw,pbuf,sizeof pbuf,&r);if(e)errno=e;return r;}
struct passwd *getpwuid(uid_t u){struct passwd *r;int e=getpwuid_r(u,&pw,pbuf,sizeof pbuf,&r);if(e)errno=e;return r;}
struct group *getgrnam(const char *n){struct group *r;int e=getgrnam_r(n,&gr,gbuf,sizeof gbuf,&r);if(e)errno=e;return r;}
struct group *getgrgid(gid_t i){struct group *r;int e=getgrgid_r(i,&gr,gbuf,sizeof gbuf,&r);if(e)errno=e;return r;}
void endpwent(void){if(pfile){fclose(pfile);pfile=0;}}
void endgrent(void){if(gfile){fclose(gfile);gfile=0;}}
void setpwent(void){endpwent();pfile=fopen("/etc/passwd","r");}
void setgrent(void){endgrent();gfile=fopen("/etc/group","r");}
struct passwd *getpwent(void){
    if(!pfile){pfile=fopen("/etc/passwd","r");if(!pfile)return 0;}
    struct passwd *r;int saved=errno,e=passwd_scan(pfile,0,0,1,&pw,pbuf,sizeof pbuf,&r);
    errno=e?e:saved;return r;
}
struct group *getgrent(void){
    if(!gfile){gfile=fopen("/etc/group","r");if(!gfile)return 0;}
    struct group *r;int saved=errno,e=group_scan(gfile,0,0,1,&gr,gbuf,sizeof gbuf,&r);
    errno=e?e:saved;return r;
}
int getgrouplist(const char *user,gid_t primary,gid_t *groups,int *ngroups){
    if(!user||!ngroups||*ngroups<0||(*ngroups&&!groups)){errno=EINVAL;return -1;}
    int capacity=*ngroups,count=1;
    if(capacity)groups[0]=primary;
    FILE *f=fopen("/etc/group","r");if(!f)return -1;
    gid_t *ids=malloc(sizeof *ids);if(!ids){fclose(f);errno=ENOMEM;return -1;}
    ids[0]=primary;
    char *line=0;size_t cap=0;int rc;
    while((rc=next_line(f,&line,&cap))>0){
        char *a[4];unsigned g;
        if(!split(line,a,4)||!id(a[2],&g))continue;
        int member=0;
        for(char *p=a[3];*p;){
            char *e=strchr(p,',');if(e)*e=0;
            if(!strcmp(p,user)){member=1;break;}
            if(!e)break;
            p=e+1;
        }
        if(!member)continue;
        int i=0;while(i<count&&ids[i]!=g)++i;
        if(i<count)continue;
        if(count==INT_MAX||(size_t)count>=SIZE_MAX/sizeof *ids){rc=-EOVERFLOW;break;}
        gid_t *next=realloc(ids,((size_t)count+1)*sizeof *ids);
        if(!next){rc=-ENOMEM;break;}
        ids=next;ids[count]=g;if(count<capacity)groups[count]=g;++count;
    }
    free(line);free(ids);fclose(f);
    if(rc<0){errno=-rc;return -1;}
    *ngroups=count;
    return count>capacity?-1:count;
}

/* Native bootstrap login compatibility: there is no authenticated
 * login/utmp database yet. Resolve the real UID in the guest passwd
 * database, not the effective UID or caller-controlled environment.
 * Once a login session identity exists, use it instead.
 * The reentrant form returns an error number and preserves errno. */
int getlogin_r(char *name,size_t len){
    if(!name)return EINVAL;
    if(!len)return ERANGE;
    struct passwd entry,*result=NULL;
    char scratch[4096];
    int error=getpwuid_r(getuid(),&entry,scratch,sizeof scratch,&result);
    if(error)return error;
    if(!result)return ENOENT;
    size_t count=strlen(entry.pw_name)+1;
    if(count>len)return ERANGE;
    memcpy(name,entry.pw_name,count);
    return 0;
}
char *getlogin(void){
    /* Traditional non-reentrant API, same lifetime as getpwuid(). */
    static char name[4096];
    int error=getlogin_r(name,sizeof name);
    if(error){errno=error;return NULL;}
    return name;
}

/* Install supplementary groups using the guest database and kernel ABI.
 * Never report success when the kernel rejects a credential change. */
int initgroups(const char *user,gid_t primary){
    if(!user){errno=EINVAL;return -1;}
    int capacity=1,count=capacity;
    gid_t *groups=malloc(sizeof *groups);
    if(!groups){errno=ENOMEM;return -1;}
    for(;;){
        count=capacity;
        if(getgrouplist(user,primary,groups,&count)>=0)break;
        if(count<=capacity){int e=errno;free(groups);errno=e;return -1;}
        gid_t *next=reallocarray(groups,(size_t)count,sizeof *groups);
        if(!next){free(groups);errno=ENOMEM;return -1;}
        groups=next;capacity=count;
    }
    int rc=setgroups((size_t)count,groups),saved=errno;
    free(groups);errno=saved;return rc;
}
