#include <getopt.h>
#include <string.h>
#include <stdio.h>
char *optarg;
int optind=1,opterr=1,optopt;
static const char *next;
static int previous=1,finished;
static int fail(char *const argv[],const char *spec,const char *message,const char *arg,int missing) {
    if(opterr && *spec!=':')fprintf(stderr,"%s: %s: %s\n",argv[0],message,arg);
    return missing && *spec==':' ? ':' : '?';
}
static int parse(int argc,char *const argv[],const char *spec,const struct option *options,int *index){
    if(optind==0){optind=1;next=0;finished=0;}
    if(optind!=previous){next=0;finished=0;}
    optarg=0;optopt=0;
    if(*spec=='+'||*spec=='-')spec++;
    if(finished)return -1;
    if(!next||!*next){
        if(optind>=argc || !argv[optind] || argv[optind][0]!='-' || !argv[optind][1])return -1;
        const char *arg=argv[optind++];
        previous=optind;
        if(!strcmp(arg,"--")){finished=1;return -1;}
        if(options && arg[1]=='-'){
            const char *name=arg+2,*eq=strchr(name,'=');
            size_t n=eq?(size_t)(eq-name):strlen(name);
            int found=-1,ambiguous=0;
            for(int i=0;options[i].name;i++){
                if(!n||strncmp(name,options[i].name,n))continue;
                if(strlen(options[i].name)==n){found=i;ambiguous=0;break;}
                if(found>=0)ambiguous=1;else found=i;
            }
            if(found<0||ambiguous)return fail(argv,spec,ambiguous?"ambiguous option":"unknown option",arg,0);
            const struct option *o=&options[found];
            optopt=o->val;
            if(eq){if(o->has_arg==no_argument)return fail(argv,spec,"option does not take an argument",arg,0);optarg=(char*)eq+1;}
            else if(o->has_arg==required_argument){if(optind>=argc)return fail(argv,spec,"option requires an argument",arg,1);optarg=argv[optind++];previous=optind;}
            optopt=0;
            if(index)*index=found;
            if(o->flag){*o->flag=o->val;return 0;}
            return o->val;
        }
        next=arg+1;
    }
    unsigned char c=(unsigned char)*next++;
    const char *p=strchr(spec,c);
    if(!p||c==':'){optopt=c;char name[3]={'-',(char)c,0};return fail(argv,spec,"unknown option",name,0);}
    if(p[1]==':'){
        if(*next){optarg=(char*)next;next=0;}
        else if(p[2]!=':'){
            if(optind>=argc){optopt=c;next=0;char name[3]={'-',(char)c,0};return fail(argv,spec,"option requires an argument",name,1);}
            optarg=argv[optind++];next=0;previous=optind;
        }
    }
    return c;
}
int getopt(int argc,char *const argv[],const char *spec){return parse(argc,argv,spec,0,0);}
int getopt_long(int argc,char *const argv[],const char *spec,const struct option *options,int *index){return parse(argc,argv,spec,options,index);}
