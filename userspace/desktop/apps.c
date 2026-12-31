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
    int p[2];
    if(pipe2(p,O_CLOEXEC)<0){term_error(t,"Could not allocate command pipe");term_prompt(t);return -1;}
    int flags=fcntl(p[0],F_GETFL);
    if(flags<0||fcntl(p[0],F_SETFL,flags|O_NONBLOCK)<0){
        close(p[0]);close(p[1]);term_error(t,"Nonblocking pipe unavailable");term_prompt(t);return -1;
    }
    pid_t child=fork();
    if(child==0){
        signal(SIGPIPE,SIG_DFL);
        /* Own a process group so Cancel/Close can target the command, not
         * the desktop or its original login shell. No console/PTY access. */
        (void)setpgid(0,0);
        close(p[0]);
        int nullfd=open("/dev/null",O_RDONLY);
        if(nullfd<0||dup2(nullfd,0)<0||dup2(p[1],1)<0||dup2(p[1],2)<0)_exit(126);
        if(nullfd>2)close(nullfd);
        if(p[1]>2)close(p[1]);
        if(chdir(t->cwd)<0){(void)write(2,"chdir failed\n",13);_exit(126);}
        (void)setenv("TERM","dumb",1);
        char *argv[]={"bash","-c",(char *)command,0};
        execv("/bin/bash",argv);argv[0]="sh";execv("/bin/sh",argv);
        (void)write(2,"shell unavailable\n",18);_exit(127);
    }
    close(p[1]);
    if(child<0){close(p[0]);term_error(t,"Could not start command");term_prompt(t);return -1;}
    t->child=child;t->out_fd=p[0];t->exited=0;t->escape=0;
    t->group=setpgid(child,child)==0||getpgid(child)==child;
    return 0;
}
int terminal_tick(Terminal *t){
    int changed=0,done=0;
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
        close_out(t);t->exited=0;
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
void app_init(App *a,enum AppKind kind){
    memset(a,0,sizeof *a);a->kind=kind;
    if(kind==APP_TERMINAL){
        Terminal *t=&a->data.terminal;t->out_fd=-1;
        if(!getcwd(t->cwd,sizeof t->cwd))copy_text(t->cwd,sizeof t->cwd,"/");
        term_puts(t,"Mirage command console\nEnter a shell command. Ctrl+C cancels it.\n");term_prompt(t);
    }else if(kind==APP_FILES){
        a->data.files.srcfd=a->data.files.dstfd=-1;
        copy_text(a->data.files.path,sizeof a->data.files.path,"/");files_list(&a->data.files);
    }else if(kind==APP_SYSTEM)monitor_refresh(&a->data.monitor,0);
    else {
        WlPeer *p=calloc(1,sizeof *p);a->data.wayland=p;
        if(p&&peer_open(p,"/usr/bin/mirage-wayland-demo"))p->failed=1;
    }
}
static void draw_terminal(Canvas *c,Rect r,const Terminal *t){
    canvas_rect(c,r,DARK);
    int cols=(r.w-24)/8,rows=(r.h-42)/17;
    if(cols<1||rows<1)return;
    /* Display most recent wrapped text; the current command line is pinned
     * to the bottom separately and remains visible during output. */
    unsigned first=t->count,used=0;
    while(first>0&&used<(unsigned)rows){
        const char *line=t->lines[(t->start+first-1)%TERM_LINES];
        unsigned len=(unsigned)strlen(line),need=len?(len+(unsigned)cols-1)/(unsigned)cols:1;
        if(used+need>(unsigned)rows)break;
        --first;used+=need;
    }
    int y=r.y+10;
    for(unsigned i=first;i<t->count;++i){
        const char *line=t->lines[(t->start+i)%TERM_LINES];unsigned len=(unsigned)strlen(line);
        for(unsigned off=0;off<len||off==0;off+=(unsigned)cols){
            canvas_mono(c,(Rect){r.x+12,y,cols*8,16},line+off,TEXT);
            y+=17;if(!len)break;
        }
    }
    canvas_rect(c,(Rect){r.x+1,r.y+r.h-34,r.w-2,33},PANEL);
    if(t->child>0||t->out_fd>=0)
        canvas_text(c,(Rect){r.x+12,r.y+r.h-26,r.w-24,20},"Running... Ctrl+C to cancel",ACCENT,1);
    else{
        const char *cmd=t->command;unsigned skip=t->command_len>(unsigned)(cols-3)?t->command_len-(unsigned)(cols-3):0;
        canvas_mono(c,(Rect){r.x+12,r.y+r.h-25,16,18},"> ",ACCENT);
        canvas_mono(c,(Rect){r.x+28,r.y+r.h-25,r.w-40,18},cmd+skip,TEXT);
    }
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
void app_draw(Canvas *c,Rect r,const App *a){
    Rect prior=c->clip;c->clip=rect_intersect(prior,r);
    if(a->kind==APP_TERMINAL)draw_terminal(c,r,&a->data.terminal);
    else if(a->kind==APP_FILES)draw_files(c,r,&a->data.files);
    else if(a->kind==APP_SYSTEM)draw_monitor(c,r,&a->data.monitor);
    else draw_wayland(c,r,a->data.wayland);
    c->clip=prior;
}
int app_key(App *a,int ch){
    if(a->kind==APP_FILES)return file_key(&a->data.files,ch);
    if(a->kind!=APP_TERMINAL)return 0;
    Terminal *t=&a->data.terminal;
    if(ch==3){terminal_signal(t,SIGINT);return 1;}
    if(t->child>0||t->out_fd>=0)return 0;
    if(ch=='\b'){if(t->command_len)t->command[--t->command_len]=0;return 1;}
    if(ch=='\n'){
        term_puts(t,t->command);term_puts(t,"\n");
        (void)terminal_run(t,t->command);t->command_len=0;t->command[0]=0;return 1;
    }
    if(ch>=32&&ch<127&&t->command_len<sizeof t->command-1){
        t->command[t->command_len++]=(char)ch;t->command[t->command_len]=0;return 1;
    }
    return 0;
}
int app_click(App *a,Rect r,int x,int y){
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
    return 0;
}
int app_busy(const App *a){
    if(a->kind==APP_WAYLAND)return a->data.wayland&&a->data.wayland->pid>0;
    if(a->kind==APP_FILES)return a->data.files.srcfd>=0;
    return a->kind==APP_TERMINAL&&(a->data.terminal.child>0||a->data.terminal.out_fd>=0||a->data.terminal.exited);
}
int app_closing(const App *a){return a->kind==APP_TERMINAL?a->data.terminal.closing:a->kind==APP_FILES?a->data.files.closing:a->kind==APP_WAYLAND&&a->data.wayland&&a->data.wayland->closing;}
void app_presented(App *a,uint32_t ms){
    if(a->kind==APP_WAYLAND&&a->data.wayland&&a->data.wayland->core.ready_callbacks)
        (void)wl_presented(&a->data.wayland->core,ms);
}
void app_cancel(App *a,int force){
    if(a->kind==APP_FILES){a->data.files.closing=1;if(a->data.files.srcfd>=0)file_copy_end(&a->data.files,0);return;}
    if(a->kind==APP_WAYLAND&&a->data.wayland){peer_cancel(a->data.wayland);return;}
    if(a->kind==APP_TERMINAL){a->data.terminal.closing=1;terminal_signal(&a->data.terminal,force?SIGKILL:SIGTERM);}
}
void app_dispose(App *a){
    if(a->kind==APP_FILES){if(a->data.files.srcfd>=0)file_copy_end(&a->data.files,0);return;}
    if(a->kind==APP_WAYLAND&&a->data.wayland){peer_dispose(a->data.wayland);free(a->data.wayland);a->data.wayland=0;return;}
    if(a->kind==APP_TERMINAL){
        terminal_signal(&a->data.terminal,SIGKILL);close_out(&a->data.terminal);
        if(a->data.terminal.child>0){
            int status;(void)waitpid(a->data.terminal.child,&status,WNOHANG);
        }
    }
}
