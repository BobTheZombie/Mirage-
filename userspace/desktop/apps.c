#define _GNU_SOURCE 1
#include "apps.h"
#include <unistd.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <fcntl.h>
#include <dirent.h>
#include <errno.h>
#include <signal.h>
#include <sys/wait.h>
#include <sys/stat.h>
#ifdef __MIRAGE__
#include <mirage/audio.h>
#endif

static void copy_text(char *out,size_t cap,const char *s){
    if(!cap)return;
    size_t n=strlen(s);if(n>=cap)n=cap-1;memcpy(out,s,n);out[n]=0;
}
static void term_next(Terminal *t){
    if(t->count<TERM_LINES)++t->count;
    else t->start=(t->start+1)%TERM_LINES;
    t->col=0;t->lines[(t->start+t->count-1)%TERM_LINES][0]=0;
}
void terminal_append(Terminal *t,const char *data,unsigned len){
    if(!t->count)term_next(t);
    for(unsigned i=0;i<len;++i){
        unsigned char c=(unsigned char)data[i];
        /* Strip simple ANSI CSI/OSC control sequences. Actual terminal
         * emulation/PTY support is intentionally a separate milestone. */
        if(t->escape){
            if(t->escape==1){t->escape=c=='['?2:c==']'?3:0;}
            else if(t->escape==2){if(c>=0x40&&c<=0x7e)t->escape=0;}
            else if(t->escape==3){if(c==7)t->escape=0;else if(c==27)t->escape=4;}
            else if(t->escape==4)t->escape=c=='\\'?0:3;
            continue;
        }
        if(c==27){t->escape=1;continue;}
        if(c=='\r')continue;
        if(c=='\n'){term_next(t);continue;}
        if(c=='\b'){
            if(t->col){--t->col;t->lines[(t->start+t->count-1)%TERM_LINES][t->col]=0;}
            continue;
        }
        if(c=='\t')c=' ';
        if(c<32)continue;
        if(c>126)c='?';
        if(t->col==TERM_COLS)term_next(t);
        char *line=t->lines[(t->start+t->count-1)%TERM_LINES];
        line[t->col++]=(char)c;line[t->col]=0;
    }
}
static void term_puts(Terminal *t,const char *s){terminal_append(t,s,(unsigned)strlen(s));}
static void term_prompt(Terminal *t){
    term_puts(t,"\n");
    term_puts(t,t->cwd);term_puts(t," # ");
}
static void term_error(Terminal *t,const char *s){term_puts(t,s);term_puts(t,"\n");}
static void close_in(Terminal *t){
    if(t->in_fd>=0){close(t->in_fd);t->in_fd=-1;}
    t->stdin_len=t->stdin_sent=t->stdin_eof=0;
}
static void flush_in(Terminal *t){
    if(t->in_fd<0)return;
    if(t->stdin_sent<t->stdin_len){
        ssize_t n=write(t->in_fd,t->stdin_pending+t->stdin_sent,t->stdin_len-t->stdin_sent);
        if(n>0)t->stdin_sent+=(unsigned)n;
        else if(n<0&&errno!=EAGAIN&&errno!=EWOULDBLOCK&&errno!=EINTR){close_in(t);return;}
    }
    if(t->stdin_sent==t->stdin_len){
        t->stdin_sent=t->stdin_len=0;
        if(t->stdin_eof)close_in(t);
    }
}
static void close_out(Terminal *t){if(t->out_fd>=0){close(t->out_fd);t->out_fd=-1;}}
static int terminal_cd(Terminal *t,const char *path){
    /* Update this window's working directory without changing the
     * compositor's cwd. Keep the validated absolute pathname. */
    char joined[PATH_CAP];
    if(path[0]=='/') {
        if(strlen(path)>=sizeof joined)return -1;
        copy_text(joined,sizeof joined,path);
    }else{
        int n=snprintf(joined,sizeof joined,"%s/%s",t->cwd,path);
        if(n<0||(size_t)n>=sizeof joined)return -1;
    }
    struct stat st;
    if(stat(joined,&st)<0||!S_ISDIR(st.st_mode))return -1;
    copy_text(t->cwd,sizeof t->cwd,joined);return 0;
}
int terminal_run(Terminal *t,const char *command){
    if(t->child>0||t->out_fd>=0)return -1;
    if(!strcmp(command,"clear")){
        t->start=t->count=t->col=t->escape=0;term_next(t);term_prompt(t);return 0;
    }
    if(!strcmp(command,"cd")||!strncmp(command,"cd ",3)){
        const char *path=command[2]?command+3:"/";
        while(*path==' ')++path;
        if(!*path)path="/";
        if(terminal_cd(t,path))term_error(t,"cd: directory unavailable");
        term_prompt(t);return 0;
    }
    if(!*command){term_prompt(t);return 0;}
    int p[2],in[2];
    if(pipe2(p,O_CLOEXEC)<0){term_error(t,"Could not allocate command pipe");term_prompt(t);return -1;}
    int flags=fcntl(p[0],F_GETFL);
    if(flags<0||fcntl(p[0],F_SETFL,flags|O_NONBLOCK)<0){
        close(p[0]);close(p[1]);term_error(t,"Nonblocking pipe unavailable");term_prompt(t);return -1;
    }
    if(pipe2(in,O_CLOEXEC)<0){close(p[0]);close(p[1]);term_error(t,"Could not allocate stdin pipe");term_prompt(t);return -1;}
    flags=fcntl(in[1],F_GETFL);
    if(flags<0||fcntl(in[1],F_SETFL,flags|O_NONBLOCK)<0){
        close(in[0]);close(in[1]);close(p[0]);close(p[1]);term_error(t,"Nonblocking stdin unavailable");term_prompt(t);return -1;
    }
    pid_t child=fork();
    if(child==0){
        signal(SIGPIPE,SIG_DFL);
        /* Own a process group so Cancel/Close can target the command, not
         * the desktop or its original login shell. No console/PTY access. */
        (void)setpgid(0,0);
        close(p[0]);close(in[1]);
        if(dup2(in[0],0)<0||dup2(p[1],1)<0||dup2(p[1],2)<0)_exit(126);
        if(in[0]>2)close(in[0]);
        if(p[1]>2)close(p[1]);
        if(chdir(t->cwd)<0){(void)write(2,"chdir failed\n",13);_exit(126);}
        (void)setenv("TERM","dumb",1);
        char *argv[]={"bash","-c",(char *)command,0};
        execv("/bin/bash",argv);argv[0]="sh";execv("/bin/sh",argv);
        (void)write(2,"shell unavailable\n",18);_exit(127);
    }
    close(p[1]);close(in[0]);
    if(child<0){close(p[0]);close(in[1]);term_error(t,"Could not start command");term_prompt(t);return -1;}
    t->child=child;t->out_fd=p[0];t->in_fd=in[1];t->exited=0;t->escape=0;
    t->group=setpgid(child,child)==0||getpgid(child)==child;
    return 0;
}
int terminal_tick(Terminal *t){
    int changed=0,done=0;
    flush_in(t);
    if(t->out_fd>=0){
        /* Bound output work so a noisy command cannot starve the pointer. */
        for(int i=0;i<4;++i){
            char buf[1024];ssize_t n=read(t->out_fd,buf,sizeof buf);
            if(n>0){terminal_append(t,buf,(unsigned)n);changed=1;continue;}
            if(n==0){close_out(t);done=1;break;}
            if(errno==EINTR)continue;
            if(errno==EAGAIN||errno==EWOULDBLOCK){done=1;break;}
            close_out(t);done=1;changed=1;term_error(t,"Command output error");break;
        }
    }
    if(t->child>0&&!t->exited){
        int status=0;pid_t got=waitpid(t->child,&status,WNOHANG);
        if(got==t->child){
            t->exited=1;t->exit_status=WIFEXITED(status)?WEXITSTATUS(status):WIFSIGNALED(status)?128+WTERMSIG(status):1;
            t->child=0;t->group=0;changed=1;
        }else if(got<0&&errno==ECHILD){
            t->exited=1;t->exit_status=1;t->child=0;t->group=0;changed=1;
        }
    }
    if(t->exited&&(t->out_fd<0||done)){
        /* A background descendant may still hold the pipe. Do not wait
         * forever after the tracked shell exits. */
        close_out(t);close_in(t);t->exited=0;t->command_len=t->caret=0;t->command[0]=0;
        if(!t->closing){
            char result[48];int n=snprintf(result,sizeof result,"\n[exit %d]",t->exit_status);
            if(n>0)term_puts(t,result);
            term_prompt(t);
        }
        changed=1;
    }
    return changed;
}
static void terminal_signal(Terminal *t,int sig){
    if(t->child<=0)return;
    /* A tracked unreaped child cannot have its PID recycled. Verify the
     * process group before using a negative PID. */
    if(t->group&&getpgid(t->child)==t->child){if(kill(-t->child,sig)==0)return;}
    (void)kill(t->child,sig);
}
static int join_path(char *out,size_t cap,const char *dir,const char *name){
    int n=snprintf(out,cap,"%s%s%s",dir,!strcmp(dir,"/")?"":"/",name);
    return n>=0&&(size_t)n<cap;
}
static void files_list(Files *f){
    f->count=f->offset=f->show_preview=f->limited=0;f->selected=-1;f->edit=0;f->message[0]=0;
    DIR *d=opendir(f->path);
    if(!d){copy_text(f->message,sizeof f->message,"Cannot open directory");return;}
    struct dirent *e;
    /* Bound both stored entries and scanned records. */
    for(unsigned scan=0;scan<512;++scan){
        e=readdir(d);
        if(!e)break;
        if(!strcmp(e->d_name,".")||!strcmp(e->d_name,".."))continue;
        if(strlen(e->d_name)>=sizeof f->entries[0].name){f->limited=1;continue;}
        if(f->count==FILE_CAP){f->limited=1;break;}
        FileEntry *a=&f->entries[f->count++];
        copy_text(a->name,sizeof a->name,e->d_name);a->type=e->d_type;
        if(a->type==DT_UNKNOWN){
            char path[PATH_CAP];struct stat st;
            if(join_path(path,sizeof path,f->path,a->name)&&lstat(path,&st)==0)
                a->type=S_ISDIR(st.st_mode)?DT_DIR:S_ISREG(st.st_mode)?DT_REG:DT_UNKNOWN;
        }
    }
    closedir(d);
    /* Sort directories first, then names. Bounded insertion sort. */
    for(unsigned i=1;i<f->count;++i){
        FileEntry tmp=f->entries[i];unsigned j=i;
        while(j){
            FileEntry *prev=&f->entries[j-1];
            int move=(tmp.type==DT_DIR&&prev->type!=DT_DIR)||
                ((tmp.type==DT_DIR)==(prev->type==DT_DIR)&&strcmp(tmp.name,prev->name)<0);
            if(!move)break;
            f->entries[j]=*prev;--j;
        }
        f->entries[j]=tmp;
    }
    if(f->limited)copy_text(f->message,sizeof f->message,"Showing a bounded directory listing");
}
static void files_parent(Files *f){
    if(f->show_preview){f->show_preview=0;return;}
    char *slash=strrchr(f->path,'/');
    if(slash&&slash!=f->path)*slash=0;
    else copy_text(f->path,sizeof f->path,"/");
    files_list(f);
}
static void files_open(Files *f,unsigned i){
    if(i>=f->count)return;
    char path[PATH_CAP];
    if(!join_path(path,sizeof path,f->path,f->entries[i].name)){
        copy_text(f->message,sizeof f->message,"Path too long");return;
    }
    struct stat st;
    if(lstat(path,&st)<0){copy_text(f->message,sizeof f->message,"Entry unavailable");return;}
    if(S_ISDIR(st.st_mode)){copy_text(f->path,sizeof f->path,path);files_list(f);return;}
    if(!S_ISREG(st.st_mode)){copy_text(f->message,sizeof f->message,"Only directories and regular files can be opened");return;}
    int fd=open(path,O_RDONLY|O_NOFOLLOW|O_NONBLOCK);
    if(fd<0){copy_text(f->message,sizeof f->message,"Cannot open file");return;}
    if(fstat(fd,&st)<0||!S_ISREG(st.st_mode)){
        close(fd);copy_text(f->message,sizeof f->message,"Not a regular file");return;
    }
    ssize_t n=read(fd,f->preview,sizeof f->preview-1);close(fd);
    if(n<0){copy_text(f->message,sizeof f->message,"Cannot read file");return;}
    for(ssize_t j=0;j<n;++j){
        unsigned char c=(unsigned char)f->preview[j];
        if(c=='\r'||c=='\t')f->preview[j]=' ';
        else if(c!='\n'&&(c<32||c>126))f->preview[j]='.';
    }
    f->preview[n]=0;f->show_preview=1;copy_text(f->message,sizeof f->message,f->entries[i].name);
}
/* Local root-session file operations. Only explicit UI actions write QFS.
 * No recursive removal and no shell interpolation of path names. */
static int selected_path(Files *f,char *out){
    return f->selected>=0&&(unsigned)f->selected<f->count&&join_path(out,PATH_CAP,f->path,f->entries[f->selected].name);
}
static int valid_name(const char *s){
    if(!*s||!strcmp(s,".")||!strcmp(s,".."))return 0;
    for(;*s;++s)if(*s=='/'||(unsigned char)*s<32)return 0;
    return 1;
}
static void file_edit(Files *f,int mode){
    if(f->srcfd>=0)return;
    if(mode!=1&&(f->selected<0||(unsigned)f->selected>=f->count)){copy_text(f->message,sizeof f->message,"Select an item first");return;}
    f->edit=mode;f->input[0]=0;f->input_len=0;
    if(mode==2){copy_text(f->input,sizeof f->input,f->entries[f->selected].name);f->input_len=(unsigned)strlen(f->input);}
}
static void file_commit(Files *f){
    char src[PATH_CAP],dst[PATH_CAP];int mode=f->edit,ok=0;f->edit=0;
    struct stat st;
    if(mode==1||mode==2){
        if(!valid_name(f->input)||!join_path(dst,sizeof dst,f->path,f->input)){
            copy_text(f->message,sizeof f->message,"Invalid name");return;
        }
        if(mode==1)ok=mkdir(dst,0755)==0;
        else if(selected_path(f,src)){
            /* Do not intentionally replace an existing destination. */
            if(!strcmp(src,dst))return;
            if(lstat(dst,&st)==0){copy_text(f->message,sizeof f->message,"Destination exists");return;}
            if(errno!=ENOENT){copy_text(f->message,sizeof f->message,"Destination unavailable");return;}
            ok=rename(src,dst)==0;
        }
    }else if(mode==3&&selected_path(f,src)&&lstat(src,&st)==0){
        if(S_ISDIR(st.st_mode))ok=rmdir(src)==0;
        else if(S_ISREG(st.st_mode)||S_ISLNK(st.st_mode))ok=unlink(src)==0;
    }
    if(ok){files_list(f);copy_text(f->message,sizeof f->message,mode==1?"Folder created":mode==2?"Renamed":"Removed");}
    else copy_text(f->message,sizeof f->message,"Operation failed (check QFS and permissions)");
}
static void file_copy_end(Files *f,int success){
    if(f->srcfd>=0){close(f->srcfd);f->srcfd=-1;}
    if(f->dstfd>=0){
        if(success&&fsync(f->dstfd))success=0;
        if(close(f->dstfd))success=0;
        f->dstfd=-1;
    }
    if(!success&&f->copy_target[0]){
        struct stat st;
        /* Only remove the incomplete file created by this job. */
        if(lstat(f->copy_target,&st)==0&&st.st_ino==f->copy_inode&&S_ISREG(st.st_mode))
            (void)unlink(f->copy_target);
    }
    f->copy_target[0]=0;files_list(f);
    copy_text(f->message,sizeof f->message,success?"Copy complete":"Copy cancelled or failed");
}
static void file_paste(Files *f){
    if(!f->clipboard[0]){copy_text(f->message,sizeof f->message,"Copy an item first");return;}
    const char *name=strrchr(f->clipboard,'/');name=name?name+1:f->clipboard;
    if(!valid_name(name)||!join_path(f->copy_target,sizeof f->copy_target,f->path,name)){
        copy_text(f->message,sizeof f->message,"Invalid destination");return;
    }
    struct stat st;
    int src=open(f->clipboard,O_RDONLY|O_NOFOLLOW|O_NONBLOCK);
    if(src<0||fstat(src,&st)||!S_ISREG(st.st_mode)||st.st_size<0||(uint64_t)st.st_size>64u*1024u*1024u){
        if(src>=0)close(src);
        copy_text(f->message,sizeof f->message,"Only regular files up to 64 MiB");f->copy_target[0]=0;return;
    }
    uint64_t size=(uint64_t)st.st_size;
    int dst=open(f->copy_target,O_WRONLY|O_CREAT|O_EXCL|O_NOFOLLOW,0644);
    if(dst<0){close(src);copy_text(f->message,sizeof f->message,"Destination exists or cannot create");f->copy_target[0]=0;return;}
    if(fstat(dst,&st)||!S_ISREG(st.st_mode)){
        close(dst);close(src);f->copy_target[0]=0;copy_text(f->message,sizeof f->message,"Destination verification failed");return;
    }
    f->srcfd=src;f->dstfd=dst;f->copy_inode=st.st_ino;f->copied=0;f->copy_size=size;f->edit=0;
}
static int file_copy_tick(Files *f){
    if(f->srcfd<0)return 0;
    /* At most 16 KiB per desktop iteration. Use exclusive output creation
     * and never recursively copy directories. */
    for(int i=0;i<4;++i){
        char buf[4096];size_t want=sizeof buf;
        uint64_t left=f->copy_size-f->copied;
        if(!left){file_copy_end(f,1);return 1;}
        if(left<want)want=(size_t)left;
        ssize_t n=read(f->srcfd,buf,want);
        if(n<=0){file_copy_end(f,0);return 1;}
        size_t off=0;
        while(off<(size_t)n){
            ssize_t w=write(f->dstfd,buf+off,(size_t)n-off);
            if(w<=0){file_copy_end(f,0);return 1;}off+=(size_t)w;
        }
        f->copied+=(uint64_t)n;
    }
    snprintf(f->message,sizeof f->message,"Copying %llu / %llu KiB",(unsigned long long)(f->copied/1024),(unsigned long long)(f->copy_size/1024));
    return 1;
}
static int file_key(Files *f,int ch){
    if(f->srcfd>=0){if(ch==27){file_copy_end(f,0);return 1;}return 0;}
    if(f->edit){
        if(ch==27){f->edit=0;return 1;}
        if(ch=='\n'){file_commit(f);return 1;}
        if(f->edit==3)return 0;
        if(ch=='\b'){if(f->input_len)f->input[--f->input_len]=0;return 1;}
        if(ch>=32&&ch<127&&f->input_len<sizeof f->input-1){f->input[f->input_len++]=(char)ch;f->input[f->input_len]=0;return 1;}
        return 0;
    }
    if(ch=='\n'&&f->selected>=0&&!f->show_preview){files_open(f,(unsigned)f->selected);return 1;}
    if(ch==27&&f->show_preview){f->show_preview=0;return 1;}
    return 0;
}
/* Read actual proc snapshots, never synthesize a CPU or memory sample. */
static int snapshot(const char *path,char *dst,size_t cap){
    int fd=open(path,O_RDONLY|O_NONBLOCK);if(fd<0){dst[0]=0;return -1;}
    size_t used=0;int complete=0;
    while(used+1<cap){
        ssize_t n=read(fd,dst+used,cap-used-1);
        if(n>0){used+=(size_t)n;continue;}
        if(n==0)complete=1;
        break;
    }
    close(fd);dst[used]=0;return complete?0:-1;
}
static int number(const char *s,const char *key,uint64_t *v){
    const char *p=strstr(s,key);if(!p)return 0;
    p+=strlen(key);while(*p==' '||*p=='\t')++p;
    if(*p<'0'||*p>'9')return 0;
    uint64_t n=0;
    while(*p>='0'&&*p<='9'){unsigned d=(unsigned)(*p++-'0');if(n>(UINT64_MAX-d)/10)return 0;n=n*10+d;}
    *v=n;return 1;
}
static unsigned percent(uint64_t a,uint64_t b){
    if(!b)return 0;
    if(a>=b)return 100;
    /* Avoid overflow even when /proc provides very large counters. */
    return (unsigned)((double)a*100.0/(double)b);
}
void monitor_parse(Monitor *m,const char *cpu,const char *mem,const char *qfs,const char *up,uint64_t now){
    uint64_t total=0,available=0,user=0,cores=0,used=0,free_sectors=0,uptime=0;
    m->mem_valid=number(mem,"MemTotal:",&total)&&number(mem,"MemAvailable:",&available)&&total&&available<=total;
    m->total_kb=total;m->available_kb=available;
    m->qfs_valid=number(qfs,"data_sectors:",&used)&&number(qfs,"free_data_sectors:",&free_sectors)&&used&&free_sectors<=used;
    m->qfs_total=used;m->qfs_used=m->qfs_valid?used-free_sectors:0;
    (void)number(up,"",&uptime);m->uptime_s=uptime;
    int online=number(cpu,"online_cpus:",&cores)&&cores>0&&cores<=256;
    unsigned count=0;
    /* Only complete cpuN: lines; exclude fast_getpid/other diagnostics. */
    for(const char *p=cpu;*p;){
        const char *end=strchr(p,'\n');if(!end)break;
        if(end-p>5&&!strncmp(p,"cpu",3)){
            const char *q=p+3;while(*q>='0'&&*q<='9')++q;
            if(q>p+3&&*q==':'){
                const char *u=strstr(q," user_ns=");
                if(u&&u<end){
                    uint64_t value;
                    if(number(u," user_ns=",&value)&&UINT64_MAX-user>=value){user+=value;++count;}
                }
            }
        }
        p=end+1;
    }
    m->cpu_count=online?(unsigned)cores:0;m->cpu_valid=0;
    unsigned cpu_pct=0;
    if(online&&count==cores&&m->prior_cpus==cores&&now>m->prior_time&&user>=m->prior_user&&now-m->prior_time<=60000){
        uint64_t capacity=(now-m->prior_time)*1000000u*cores;
        cpu_pct=percent(user-m->prior_user,capacity);m->cpu_valid=1;
    }
    m->prior_cpus=online&&count==cores?(unsigned)cores:0;m->prior_time=now;m->prior_user=user;
    unsigned i=m->cursor;m->cpu[i]=m->cpu_valid?(uint8_t)cpu_pct:255;
    m->memory[i]=m->mem_valid?(uint8_t)percent(total-available,total):255;
    m->cursor=(i+1)%HISTORY;if(m->used<HISTORY)++m->used;m->updated=now;
}
static void monitor_refresh(Monitor *m,uint64_t now){
    char mem[4096],qfs[2048],up[128];char *cpu=malloc(32768);
    snapshot("/proc/meminfo",mem,sizeof mem);snapshot("/proc/qfs",qfs,sizeof qfs);snapshot("/proc/uptime",up,sizeof up);
    if(cpu&&snapshot("/proc/mtss",cpu,32768))cpu[0]=0;
    monitor_parse(m,cpu?cpu:"",mem,qfs,up,now);free(cpu);
}
void network_refresh(Network *n,uint64_t now){
    n->updated=now;
    n->present=snapshot("/proc/network",n->hardware,sizeof n->hardware)==0;
    if(!n->present)copy_text(n->hardware,sizeof n->hardware,"Kernel network diagnostics unavailable.");
    const char *fw="/usr/lib/firmware/iwlwifi-cc-a0-72.ucode";
    int fd=open(fw,O_RDONLY|O_NOFOLLOW);
    unsigned char header[88];struct stat st;
    n->firmware_ready=fd>=0&&fstat(fd,&st)==0&&S_ISREG(st.st_mode)&&st.st_size>88&&st.st_size<=16*1024*1024&&
        read(fd,header,sizeof header)==(ssize_t)sizeof header&&!memcmp(header,"\0\0\0\0IWL\n",8);
    if(fd>=0)close(fd);
    copy_text(n->firmware,sizeof n->firmware,n->firmware_ready?"AX200 ucode staged (header verified)":"AX200 ucode missing or invalid");
    copy_text(n->supplicant,sizeof n->supplicant,
        access("/usr/sbin/wpa_supplicant",X_OK)==0?"Supplicant file present; driver not ready":"Supplicant not installed; driver not ready");
}
static const char *const policy_names[]={"firmware","balanced","performance","powersave","dynamic"};
static void settings_refresh(Settings *s,uint64_t now){
    s->updated=now;s->volume_available=0;s->power_available=0;s->policy=-1;
#ifdef __MIRAGE__
    unsigned long raw=mirage_pcm_master_get();
    if(!mirage_error_to_errno(raw)&&(raw&255)<=100&&raw<=356){
        s->volume=(int)(raw&255);s->muted=(int)((raw>>8)&1);s->volume_available=1;
    }
    (void)snapshot("/proc/cpufreq",s->cpu,sizeof s->cpu);
    const char *p=strstr(s->cpu,"requested_policy: ");
    if(p){p+=18;for(int i=0;i<5;i++){size_t n=strlen(policy_names[i]);if(!strncmp(p,policy_names[i],n)&&(p[n]=='\n'||!p[n]))s->policy=i;}}
    s->power_available=s->policy>=0&&strstr(s->cpu,"feature_enabled: true")!=0;
#else
    s->cpu[0]=0;(void)policy_names;
#endif
}
static Rect volume_bar(Rect r){return (Rect){r.x+14,r.y+77,r.w-28,26};}
static Rect mute_button(Rect r){return (Rect){r.x+14,r.y+110,120,34};}
static Rect profile_button(Rect r,int i){int w=(r.w-38)/2;return (Rect){r.x+14+(i%2)*(w+10),r.y+198+(i/2)*39,w,32};}
static int settings_click(Settings *s,Rect r,int x,int y){
    if(!rect_has(r,x,y))return 0;
    Rect bar=volume_bar(r);
    if((rect_has(bar,x,y)||rect_has(mute_button(r),x,y))&&s->volume_available){
        int volume=s->volume,mute=s->muted;
        if(rect_has(bar,x,y)&&bar.w>1)volume=(x-bar.x)*100/(bar.w-1);else mute=!mute;
#ifdef __MIRAGE__
        unsigned long result=mirage_pcm_master_set((unsigned long)volume,(unsigned long)mute);
        copy_text(s->message,sizeof s->message,mirage_error_to_errno(result)?"Volume change rejected":"Volume updated");
        settings_refresh(s,s->updated);
#else
        (void)volume;(void)mute;
#endif
        return 1;
    }
    for(int i=0;i<5;i++)if(rect_has(profile_button(r,i),x,y)&&s->power_available){
#ifdef __MIRAGE__
        unsigned long result=mirage_syscall6(MIRAGE_SYS_CPUFREQ_CONTROL,(unsigned long)i,0,0,0,0,0);
        copy_text(s->message,sizeof s->message,mirage_error_to_errno(result)?"CPU policy rejected or unsupported":"CPU policy requested; inspect /proc/cpufreq");
        settings_refresh(s,s->updated);
#endif
        return 1;
    }
    return 0;
}
void app_init(App *a,enum AppKind kind){
    memset(a,0,sizeof *a);a->kind=kind;
    if(kind==APP_TERMINAL){
        Terminal *t=&a->data.terminal;t->out_fd=t->in_fd=-1;
        if(!getcwd(t->cwd,sizeof t->cwd))copy_text(t->cwd,sizeof t->cwd,"/");
        term_puts(t,"GNU/Mirage shell\n");term_prompt(t);
    }else if(kind==APP_FILES){
        a->data.files.srcfd=a->data.files.dstfd=-1;
        copy_text(a->data.files.path,sizeof a->data.files.path,"/");files_list(&a->data.files);
    }else if(kind==APP_SYSTEM)monitor_refresh(&a->data.monitor,0);
    else if(kind==APP_NETWORK)network_refresh(&a->data.network,0);
    else if(kind==APP_SETTINGS)settings_refresh(&a->data.settings,0);
    else if(kind==APP_DOOM){
        DoomPeer *p=calloc(1,sizeof *p);a->data.doom=p;
        if(p&&doom_peer_open(p,"/usr/bin/doom","/usr/share/games/doom/game.wad"))p->failed=1;
    }else {
        WlPeer *p=calloc(1,sizeof *p);a->data.wayland=p;
        if(p&&peer_open(p,"/usr/bin/mirage-wayland-demo"))p->failed=1;
    }
}
/* One inline prompt/output transcript, no separate input widget. Wrap
 * at the actual monospace glyph advance, and clip by complete rows. */
static unsigned term_line(const Terminal *t,unsigned i,char *line){
    const char *src=t->lines[(t->start+i)%TERM_LINES];
    unsigned len=(unsigned)strlen(src);memcpy(line,src,len);
    if(i+1==t->count){
        memcpy(line+len,t->command,t->command_len);len+=t->command_len;
    }
    line[len]=0;return len;
}
static void draw_terminal(Canvas *c,Rect r,const Terminal *t){
    canvas_rect(c,r,RGB(12,17,26));
    int cols=(r.w-24)/8,rows=(r.h-20)/20;
    if(cols<1||rows<1)return;
    char line[TERM_COLS+sizeof t->command+1];
    unsigned total=0;
    for(unsigned i=0;i<t->count;++i){
        unsigned len=term_line(t,i,line);
        unsigned need=len?(len+(unsigned)cols-1)/(unsigned)cols:1;
        if(i+1==t->count&&len&&(len%(unsigned)cols)==0&&t->caret==t->command_len)++need;
        total+=need;
    }
    unsigned end=total>t->scroll?total-t->scroll:1;
    unsigned first=end>(unsigned)rows?end-(unsigned)rows:0;
    unsigned row=0;
    for(unsigned i=0;i<t->count&&row<end;++i){
        unsigned len=term_line(t,i,line);
        unsigned caret=(unsigned)strlen(t->lines[(t->start+i)%TERM_LINES])+t->caret;
        unsigned need=len?(len+(unsigned)cols-1)/(unsigned)cols:1;
        if(i+1==t->count&&len&&(len%(unsigned)cols)==0&&t->caret==t->command_len)++need;
        for(unsigned n=0;n<need&&row<end;++n,++row){
            if(row<first)continue;
            unsigned off=n*(unsigned)cols,amount=len>off?len-off:0;
            if(amount>(unsigned)cols)amount=(unsigned)cols;
            char saved=line[off+amount];line[off+amount]=0;
            int y=r.y+10+(int)(row-first)*20;
            canvas_mono(c,(Rect){r.x+12,y,cols*8,20},line+off,TEXT);
            line[off+amount]=saved;
            if(!t->scroll&&i+1==t->count&&caret>=off&&caret<off+(unsigned)cols)
                canvas_rect(c,(Rect){r.x+12+(int)(caret-off)*8,y+2,2,15},ACCENT);
        }
    }
    if(t->scroll)canvas_text(c,(Rect){r.x+r.w-94,r.y+4,90,20},"Scrollback",MUTED,1);
}
static Rect files_back(Rect r){return (Rect){r.x+10,r.y+8,66,30};}
static Rect files_prev(Rect r){return (Rect){r.x+r.w-132,r.y+r.h-34,58,26};}
static Rect files_next(Rect r){return (Rect){r.x+r.w-68,r.y+r.h-34,58,26};}
static int toolbar_rows(Rect r){return r.w<420?2:1;}
static Rect file_tool(Rect r,int i){
    int cols=toolbar_rows(r)==2?3:6,step=(r.w-20)/cols;
    return (Rect){r.x+10+(i%cols)*step,r.y+44+(i/cols)*30,step-4,26};
}
static int list_y(Rect r){return r.y+48+toolbar_rows(r)*30;}
static unsigned files_rows(Rect r){int span=r.y+r.h-40-list_y(r);return span>0?(unsigned)(span/34):0;}
static void draw_files(Canvas *c,Rect r,const Files *f){
    canvas_rect(c,r,DARK);
    canvas_button(c,files_back(r),"Up",0);
    canvas_round(c,(Rect){r.x+84,r.y+8,r.w-94,30},7,CARD,255);
    canvas_text(c,(Rect){r.x+94,r.y+14,r.w-112,19},f->path,TEXT,1);
    if(f->show_preview){
        canvas_text(c,(Rect){r.x+12,r.y+48,r.w-24,20},f->message,ACCENT,1);
        canvas_mono(c,(Rect){r.x+12,r.y+75,r.w-24,r.h-80},f->preview,TEXT);
        return;
    }
    static const char *tools[]={"Open","New","Rename","Copy","Paste","Delete"};
    for(int i=0;i<6;++i)canvas_button(c,file_tool(r,i),tools[i],0);
    unsigned rows=files_rows(r);
    for(unsigned n=0;n<rows&&n+f->offset<f->count;++n){
        const FileEntry *e=&f->entries[f->offset+n];int y=list_y(r)+(int)n*34;
        if(f->selected==(int)(n+f->offset))canvas_round(c,(Rect){r.x+8,y,r.w-16,32},6,RGB(58,86,108),255);
        else if(!(n&1))canvas_round(c,(Rect){r.x+8,y,r.w-16,32},6,CARD,165);
        canvas_icon(c,(Rect){r.x+14,y+4,24,24},e->type==DT_DIR?ICON_FOLDER:ICON_FILE);
        canvas_text(c,(Rect){r.x+48,y+6,r.w-122,20},e->name,TEXT,1);
        canvas_text(c,(Rect){r.x+r.w-71,y+6,58,20},e->type==DT_DIR?"Folder":"File",MUTED,1);
    }
    char count[64];snprintf(count,sizeof count,"%u items%s",f->count,f->limited?"+":"");
    canvas_text(c,(Rect){r.x+12,r.y+r.h-30,r.w-150,20},f->message[0]?f->message:count,MUTED,1);
    canvas_button(c,files_prev(r),"Prev",0);canvas_button(c,files_next(r),"Next",0);
    if(f->edit){
        Rect box={r.x+8,r.y+(r.h-104)/2,r.w-16,104};
        canvas_round(c,box,11,PANEL,255);
        canvas_text(c,(Rect){box.x+10,box.y+8,box.w-20,24},f->edit==1?"New folder":f->edit==2?"Rename item":"Delete selected item?",TEXT,1);
        if(f->edit!=3){canvas_round(c,(Rect){box.x+10,box.y+34,box.w-20,30},6,DARK,255);canvas_text(c,(Rect){box.x+18,box.y+39,box.w-36,22},f->input,ACCENT,1);}
        else canvas_text(c,(Rect){box.x+10,box.y+34,box.w-20,30},"Only files or empty folders.",MUTED,1);
        canvas_text(c,(Rect){box.x+10,box.y+75,box.w-20,20},"Enter confirms  |  Esc cancels",ACCENT,1);
    }
}
static void graph(Canvas *c,Rect r,const Monitor *m,const uint8_t *values,const char *title,uint32_t color){
    if(r.w<100||r.h<54)return;
    canvas_round(c,r,10,CARD,225);
    canvas_text(c,(Rect){r.x+12,r.y+7,r.w-24,20},title,MUTED,1);
    unsigned latest=m->used?values[(m->cursor+HISTORY-1)%HISTORY]:255;
    char val[24];
    if(latest<=100)snprintf(val,sizeof val,"%u%%",latest);
    else snprintf(val,sizeof val,"--");
    canvas_text(c,(Rect){r.x+12,r.y+27,r.w-24,29},val,color,2);
    Rect plot={r.x+12,r.y+61,r.w-24,r.h-72};
    if(plot.h<10)return;
    for(int i=0;i<3;++i)canvas_alpha(c,(Rect){plot.x,plot.y+plot.h*i/3,plot.w,1},MUTED,40);
    for(unsigned i=0;i<m->used;++i){
        unsigned index=(m->cursor+HISTORY-m->used+i)%HISTORY,v=values[index];
        if(v>100)continue;
        int x=plot.x+(int)(HISTORY-m->used+i)*plot.w/HISTORY;
        int next=plot.x+(int)(HISTORY-m->used+i+1)*plot.w/HISTORY;
        int ht=(int)v*plot.h/100;if(ht==0)ht=1;
        canvas_round(c,(Rect){x,plot.y+plot.h-ht,next-x>1?next-x-1:1,ht},2,color,220);
    }
}
static void draw_monitor(Canvas *c,Rect r,const Monitor *m){
    canvas_rect(c,r,DARK);
    int half=(r.w-30)/2,h=r.h-112;if(h<80)h=r.h-12;
    graph(c,(Rect){r.x+10,r.y+10,half,h},m,m->cpu,"User CPU",ACCENT);
    graph(c,(Rect){r.x+20+half,r.y+10,half,h},m,m->memory,"Memory",RGB(155,173,255));
    if(r.h>=200){
        char text[160];
        if(m->mem_valid)snprintf(text,sizeof text,"%llu / %llu MiB used",(unsigned long long)((m->total_kb-m->available_kb)/1024),(unsigned long long)(m->total_kb/1024));
        else snprintf(text,sizeof text,"Memory unavailable");
        canvas_text(c,(Rect){r.x+12,r.y+h+20,r.w-24,20},text,TEXT,1);
        snprintf(text,sizeof text,"%u online CPUs   |   Uptime %llu s",m->cpu_count,(unsigned long long)m->uptime_s);
        canvas_text(c,(Rect){r.x+12,r.y+h+45,r.w-24,20},text,MUTED,1);
        if(m->qfs_valid)snprintf(text,sizeof text,"QFS storage: %u%% allocated",percent(m->qfs_used,m->qfs_total));
        else snprintf(text,sizeof text,"QFS storage unavailable");
        canvas_text(c,(Rect){r.x+12,r.y+h+70,r.w-24,20},text,MUTED,1);
    }
}
static Rect wayland_frame(Rect r,const WlPeer *p){
    if(!p||!p->core.fw||!p->core.fh||r.w<=24||r.h<=64)return (Rect){0,0,0,0};
    int w=r.w-24,h=(int)(w*p->core.fh/p->core.fw);
    if(h>r.h-64){h=r.h-64;w=(int)(h*p->core.fw/p->core.fh);}
    return (Rect){r.x+(r.w-w)/2,r.y+56,w,h};
}
void app_pointer(App *a,Rect r,int admitted,int x,int y,unsigned buttons,uint32_t ms){
    if(a->kind!=APP_WAYLAND||!a->data.wayland||!a->data.wayland->pid)return;
    WlPeer *p=a->data.wayland;Rect frame=wayland_frame(r,p);
    if(!frame.w||!frame.h)return;
    int inside=admitted&&rect_has(frame,x,y);
    int32_t fx=(int32_t)((int64_t)(x-frame.x)*p->core.fw*256/frame.w);
    int32_t fy=(int32_t)((int64_t)(y-frame.y)*p->core.fh*256/frame.h);
    if(wl_pointer_update(&p->core,inside,fx,fy,admitted?buttons:0,ms))p->core.failed=1;
}
static void draw_wayland(Canvas *c,Rect r,const WlPeer *p){
    canvas_rect(c,r,DARK);
    canvas_text(c,(Rect){r.x+12,r.y+10,r.w-24,20},"Native Wayland surface",ACCENT,1);
    const char *status=!p||p->failed?"Client failed":p->core.fw?"Client buffer committed":"Waiting for client";
    canvas_text(c,(Rect){r.x+12,r.y+32,r.w-24,20},status,MUTED,1);
    Rect image=wayland_frame(r,p);
    if(image.w>0&&image.h>0)canvas_image(c,image,p->core.frame,(int)p->core.fw,(int)p->core.fh,0);
}
static void draw_doom(Canvas *c,Rect r,const DoomPeer *p){
    canvas_rect(c,r,0);
    if(!p||!p->ready){
        canvas_text(c,(Rect){r.x+12,r.y+12,r.w-24,r.h-24},!p||p->failed?"Doom launch failed":p->finished?"Game closed":"Starting Doom...",TEXT,1);return;
    }
    int w=r.w,h=w*DOOM_WIRE_H/DOOM_WIRE_W;
    if(h>r.h){h=r.h;w=h*DOOM_WIRE_W/DOOM_WIRE_H;}
    if(w>0&&h>0)canvas_image(c,(Rect){r.x+(r.w-w)/2,r.y+(r.h-h)/2,w,h},p->pixels,DOOM_WIRE_W,DOOM_WIRE_H,0);
}
static void draw_network(Canvas *c,Rect r,const Network *n){
    canvas_rect(c,r,DARK);
    canvas_text(c,(Rect){r.x+12,r.y+8,r.w-24,30},"Network & Wi-Fi",TEXT,2);
    const char *adapter=!n->present?"PCI diagnostics unavailable":
        strstr(n->hardware,"ax200_detected: true")?"Intel AX200 detected":"Intel AX200 not detected";
    canvas_text(c,(Rect){r.x+12,r.y+43,r.w-24,24},adapter,ACCENT,1);
    canvas_text(c,(Rect){r.x+12,r.y+69,r.w-24,42},n->firmware,n->firmware_ready?ACCENT:MUTED,1);
    canvas_text(c,(Rect){r.x+12,r.y+111,r.w-24,42},n->supplicant,MUTED,1);
    canvas_round(c,(Rect){r.x+10,r.y+158,r.w-20,34},8,CARD,240);
    canvas_text(c,(Rect){r.x+18,r.y+165,r.w-36,23},"Offline - radio transport not initialized",TEXT,1);
    if(r.h>220)canvas_mono(c,(Rect){r.x+12,r.y+205,r.w-24,r.h-217},n->hardware,TEXT);
}
static void draw_settings(Canvas *c,Rect r,const Settings *s){
    canvas_rect(c,r,DARK);
    canvas_text(c,(Rect){r.x+14,r.y+9,r.w-28,27},"Sound & Power",TEXT,2);
    char line[96];
    if(s->volume_available)snprintf(line,sizeof line,"Master volume: %d%%%s",s->volume,s->muted?" (muted)":"");
    else copy_text(line,sizeof line,"Master volume unavailable");
    canvas_text(c,(Rect){r.x+14,r.y+47,r.w-28,24},line,TEXT,1);
    Rect b=volume_bar(r);canvas_round(c,b,8,CARD,255);
    if(s->volume_available){int w=b.w*s->volume/100;canvas_round(c,(Rect){b.x,b.y,w,b.h},8,ACCENT,s->muted?90:255);}
    canvas_button(c,mute_button(r),s->muted?"Unmute":"Mute",s->volume_available&&s->muted);
    canvas_text(c,(Rect){r.x+14,r.y+166,r.w-28,23},s->power_available?"CPU power policy (requested)":"CPU power policy unavailable",TEXT,1);
    const char *labels[]={"Firmware","Balanced","Performance","Power saver","Dynamic"};
    for(int i=0;i<5;i++)canvas_button(c,profile_button(r,i),labels[i],s->power_available&&s->policy==i);
    if(r.h>320)canvas_text(c,(Rect){r.x+14,r.y+320,r.w-28,r.h-326},s->message[0]?s->message:"Changes use kernel hardware policy; not a suspend control.",MUTED,1);
}
void app_draw(Canvas *c,Rect r,const App *a){
    Rect prior=c->clip;c->clip=rect_intersect(prior,r);
    if(a->kind==APP_TERMINAL)draw_terminal(c,r,&a->data.terminal);
    else if(a->kind==APP_FILES)draw_files(c,r,&a->data.files);
    else if(a->kind==APP_SYSTEM)draw_monitor(c,r,&a->data.monitor);
    else if(a->kind==APP_DOOM)draw_doom(c,r,a->data.doom);
    else if(a->kind==APP_NETWORK)draw_network(c,r,&a->data.network);
    else if(a->kind==APP_SETTINGS)draw_settings(c,r,&a->data.settings);
    else draw_wayland(c,r,a->data.wayland);
    c->clip=prior;
}
static void history_add(Terminal *t){
    if(!t->command_len)return;
    if(t->history_count==TERM_HISTORY){
        memmove(t->history,t->history+1,(TERM_HISTORY-1)*sizeof t->history[0]);--t->history_count;
    }
    copy_text(t->history[t->history_count++],sizeof t->history[0],t->command);
    t->history_cursor=t->history_count;
}
int app_special_key(App *a,uint16_t code){
    if(a->kind!=APP_TERMINAL)return 0;
    Terminal *t=&a->data.terminal;
    switch(code){
    case 0x4900:t->scroll+=8;if(t->scroll>TERM_LINES)t->scroll=TERM_LINES;return 1;
    case 0x5100:t->scroll=t->scroll>8?t->scroll-8:0;return 1;
    case 0x4b00:if(t->caret)--t->caret;return 1;
    case 0x4d00:if(t->caret<t->command_len)++t->caret;return 1;
    case 0x4700:t->caret=0;return 1;
    case 0x4f00:t->caret=t->command_len;return 1;
    case 0x5300:if(t->caret<t->command_len){memmove(t->command+t->caret,t->command+t->caret+1,t->command_len-t->caret);--t->command_len;}return 1;
    case 0x4800:case 0x5000:
        if(t->child>0||t->out_fd>=0)return 0;
        if(code==0x4800&&t->history_cursor)t->history_cursor--;
        if(code==0x5000&&t->history_cursor<t->history_count)t->history_cursor++;
        copy_text(t->command,sizeof t->command,t->history_cursor<t->history_count?t->history[t->history_cursor]:"");
        t->caret=t->command_len=(unsigned)strlen(t->command);t->scroll=0;return 1;
    default:return 0;
    }
}
int app_key(App *a,int ch){
    if(a->kind==APP_FILES)return file_key(&a->data.files,ch);
    if(a->kind!=APP_TERMINAL)return 0;
    Terminal *t=&a->data.terminal;t->scroll=0;
    int busy=t->child>0||t->out_fd>=0;
    if(ch==3){
        if(busy)terminal_signal(t,SIGINT);
        else {t->command[0]=0;t->command_len=t->caret=0;term_puts(t,"^C");term_prompt(t);}
        return 1;
    }
    if(ch==4&&busy){t->stdin_eof=1;flush_in(t);return 1;}
    if(ch=='\b'){
        if(t->caret){memmove(t->command+t->caret-1,t->command+t->caret,t->command_len-t->caret+1);--t->caret;--t->command_len;}
        return 1;
    }
    if(ch=='\n'){
        if(busy){
            if(t->in_fd<0||t->stdin_eof||t->stdin_len)return 0;
            memcpy(t->stdin_pending,t->command,t->command_len);
            t->stdin_pending[t->command_len]='\n';
            t->stdin_len=t->command_len+1;t->stdin_sent=0;
            flush_in(t);
            term_puts(t,t->command);term_puts(t,"\n");
        }else{
            history_add(t);term_puts(t,t->command);term_puts(t,"\n");
            (void)terminal_run(t,t->command);
        }
        t->command_len=t->caret=0;t->command[0]=0;return 1;
    }
    if(ch>=32&&ch<127&&t->command_len<sizeof t->command-1){
        memmove(t->command+t->caret+1,t->command+t->caret,t->command_len-t->caret+1);
        t->command[t->caret++]=(char)ch;++t->command_len;return 1;
    }
    return 0;
}
int app_click(App *a,Rect r,int x,int y){
    if(a->kind==APP_SETTINGS)return settings_click(&a->data.settings,r,x,y);
    if(a->kind!=APP_FILES)return 0;
    Files *f=&a->data.files;
    if(f->srcfd>=0||f->edit)return 0;
    if(rect_has(files_back(r),x,y)){files_parent(f);return 1;}
    if(f->show_preview)return 0;
    for(int i=0;i<6;++i)if(rect_has(file_tool(r,i),x,y)){
        char path[PATH_CAP];
        if(i==0){if(f->selected>=0)files_open(f,(unsigned)f->selected);else copy_text(f->message,sizeof f->message,"Select an item first");}
        else if(i==1)file_edit(f,1);
        else if(i==2)file_edit(f,2);
        else if(i==3){if(selected_path(f,path)){copy_text(f->clipboard,sizeof f->clipboard,path);copy_text(f->message,sizeof f->message,"Copied path; browse then Paste");}else copy_text(f->message,sizeof f->message,"Select an item first");}
        else if(i==4)file_paste(f);
        else file_edit(f,3);
        return 1;
    }
    unsigned rows=files_rows(r);
    if(rect_has(files_prev(r),x,y)){f->offset=f->offset>rows?f->offset-rows:0;return 1;}
    if(rect_has(files_next(r),x,y)){if(f->offset+rows<f->count)f->offset+=rows;return 1;}
    if(y>=list_y(r)&&y<list_y(r)+(int)rows*34){
        unsigned i=f->offset+(unsigned)(y-list_y(r))/34;
        if(i<f->count){
            if(f->selected==(int)i)files_open(f,i);
            else {f->selected=(int)i;f->message[0]=0;}
        }
        return 1;
    }
    return 0;
}
int app_tick(App *a,uint64_t now){
    if(a->kind==APP_TERMINAL)return terminal_tick(&a->data.terminal);
    if(a->kind==APP_FILES)return file_copy_tick(&a->data.files);
    if(a->kind==APP_SYSTEM&&(now-a->data.monitor.updated>=1000||!a->data.monitor.updated)){
        monitor_refresh(&a->data.monitor,now);return 1;
    }
    if(a->kind==APP_WAYLAND&&a->data.wayland)return peer_tick(a->data.wayland);
    if(a->kind==APP_DOOM&&a->data.doom)return doom_peer_tick(a->data.doom);
    if(a->kind==APP_SETTINGS&&(now-a->data.settings.updated>=1000||!a->data.settings.updated)){settings_refresh(&a->data.settings,now);return 1;}
    if(a->kind==APP_NETWORK&&(now-a->data.network.updated>=2000||!a->data.network.updated)){network_refresh(&a->data.network,now);return 1;}
    return 0;
}
int app_busy(const App *a){
    if(a->kind==APP_DOOM)return a->data.doom&&a->data.doom->pid>0;
    if(a->kind==APP_WAYLAND)return a->data.wayland&&a->data.wayland->pid>0;
    if(a->kind==APP_FILES)return a->data.files.srcfd>=0;
    return a->kind==APP_TERMINAL&&(a->data.terminal.child>0||a->data.terminal.out_fd>=0||a->data.terminal.exited);
}
int app_closing(const App *a){if(a->kind==APP_DOOM)return a->data.doom&&a->data.doom->closing;return a->kind==APP_TERMINAL?a->data.terminal.closing:a->kind==APP_FILES?a->data.files.closing:a->kind==APP_WAYLAND&&a->data.wayland&&a->data.wayland->closing;}
void app_presented(App *a,uint32_t ms){
    if(a->kind==APP_WAYLAND&&a->data.wayland&&a->data.wayland->core.ready_callbacks)
        (void)wl_presented(&a->data.wayland->core,ms);
}
void app_cancel(App *a,int force){
    if(a->kind==APP_DOOM&&a->data.doom){doom_peer_cancel(a->data.doom);return;}
    if(a->kind==APP_FILES){a->data.files.closing=1;if(a->data.files.srcfd>=0)file_copy_end(&a->data.files,0);return;}
    if(a->kind==APP_WAYLAND&&a->data.wayland){peer_cancel(a->data.wayland);return;}
    if(a->kind==APP_TERMINAL){a->data.terminal.closing=1;terminal_signal(&a->data.terminal,force?SIGKILL:SIGTERM);}
}
void app_dispose(App *a){
    if(a->kind==APP_DOOM&&a->data.doom){doom_peer_dispose(a->data.doom);free(a->data.doom);a->data.doom=0;return;}
    if(a->kind==APP_FILES){if(a->data.files.srcfd>=0)file_copy_end(&a->data.files,0);return;}
    if(a->kind==APP_WAYLAND&&a->data.wayland){peer_dispose(a->data.wayland);free(a->data.wayland);a->data.wayland=0;return;}
    if(a->kind==APP_TERMINAL){
        terminal_signal(&a->data.terminal,SIGKILL);close_in(&a->data.terminal);close_out(&a->data.terminal);
        if(a->data.terminal.child>0){
            int status;(void)waitpid(a->data.terminal.child,&status,WNOHANG);
        }
    }
}
