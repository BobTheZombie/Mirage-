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
    f->count=f->offset=f->show_preview=f->limited=0;f->message[0]=0;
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
static void read_summary(const char *path,char *dst,size_t cap,unsigned max_lines){
    if(cap<2)return;
    int fd=open(path,O_RDONLY|O_NONBLOCK);
    if(fd<0){copy_text(dst,cap,"Unavailable\n");return;}
    ssize_t n=read(fd,dst,cap-1);close(fd);
    if(n<0){copy_text(dst,cap,"Unavailable\n");return;}
    dst[n]=0;unsigned lines=0;
    for(ssize_t i=0;i<n;++i){
        unsigned char c=(unsigned char)dst[i];
        if(c=='\n'){if(++lines==max_lines){dst[i+1]=0;break;}}
        else if(c<32||c>126)dst[i]=' ';
    }
}
static void monitor_refresh(Monitor *m,uint64_t now){
    char up[96],mem[420],qfs[420];
    read_summary("/proc/uptime",up,sizeof up,1);
    read_summary("/proc/meminfo",mem,sizeof mem,6);
    read_summary("/proc/qfs",qfs,sizeof qfs,8);
    snprintf(m->text,sizeof m->text,"UPTIME (seconds)\n%s\nMEMORY\n%s\nQFS STORAGE\n%s",up,mem,qfs);
    m->updated=now;
}
void app_init(App *a,enum AppKind kind){
    memset(a,0,sizeof *a);a->kind=kind;
    if(kind==APP_TERMINAL){
        Terminal *t=&a->data.terminal;t->out_fd=-1;
        if(!getcwd(t->cwd,sizeof t->cwd))copy_text(t->cwd,sizeof t->cwd,"/");
        term_puts(t,"Mirage command console\nEnter a shell command. Ctrl+C cancels it.\n");term_prompt(t);
    }else if(kind==APP_FILES){
        copy_text(a->data.files.path,sizeof a->data.files.path,"/");files_list(&a->data.files);
    }else monitor_refresh(&a->data.monitor,0);
}
static void draw_terminal(Canvas *c,Rect r,const Terminal *t){
    canvas_rect(c,r,DARK);
    int cols=(r.w-16)/8,rows=(r.h-34)/12;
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
    int y=r.y+8;
    for(unsigned i=first;i<t->count;++i){
        const char *line=t->lines[(t->start+i)%TERM_LINES];unsigned len=(unsigned)strlen(line);
        for(unsigned off=0;off<len||off==0;off+=(unsigned)cols){
            canvas_text(c,(Rect){r.x+8,y,cols*8,8},line+off,TEXT,1);
            y+=12;if(!len)break;
        }
    }
    canvas_rect(c,(Rect){r.x+1,r.y+r.h-25,r.w-2,24},PANEL);
    if(t->child>0||t->out_fd>=0)
        canvas_text(c,(Rect){r.x+8,r.y+r.h-16,r.w-16,8},"Running... Ctrl+C to cancel",ACCENT,1);
    else{
        const char *cmd=t->command;unsigned skip=t->command_len>(unsigned)(cols-3)?t->command_len-(unsigned)(cols-3):0;
        canvas_text(c,(Rect){r.x+8,r.y+r.h-16,16,8},"> ",ACCENT,1);
        canvas_text(c,(Rect){r.x+24,r.y+r.h-16,r.w-32,8},cmd+skip,TEXT,1);
    }
}
static Rect files_back(Rect r){return (Rect){r.x+6,r.y+6,56,24};}
static Rect files_prev(Rect r){return (Rect){r.x+r.w-126,r.y+r.h-28,56,22};}
static Rect files_next(Rect r){return (Rect){r.x+r.w-64,r.y+r.h-28,58,22};}
static unsigned files_rows(Rect r){return r.h>64?(unsigned)((r.h-64)/20):0;}
static void draw_files(Canvas *c,Rect r,const Files *f){
    canvas_rect(c,r,DARK);
    canvas_button(c,files_back(r),"Back",0);
    canvas_text(c,(Rect){r.x+72,r.y+13,r.w-80,8},f->path,ACCENT,1);
    if(f->show_preview){
        canvas_text(c,(Rect){r.x+8,r.y+38,r.w-16,10},f->message,TEXT,1);
        canvas_text(c,(Rect){r.x+8,r.y+56,r.w-16,r.h-62},f->preview,TEXT,1);
        return;
    }
    unsigned rows=files_rows(r);
    for(unsigned n=0;n<rows&&n+f->offset<f->count;++n){
        const FileEntry *e=&f->entries[f->offset+n];int y=r.y+34+(int)n*20;
        canvas_rect(c,(Rect){r.x+6,y,r.w-12,19},n&1?CARD:PANEL);
        canvas_text(c,(Rect){r.x+12,y+6,40,8},e->type==DT_DIR?"DIR":"FILE",e->type==DT_DIR?ACCENT:MUTED,1);
        canvas_text(c,(Rect){r.x+60,y+6,r.w-68,8},e->name,TEXT,1);
    }
    canvas_text(c,(Rect){r.x+8,r.y+r.h-21,r.w-140,8},f->message,MUTED,1);
    canvas_button(c,files_prev(r),"Prev",0);canvas_button(c,files_next(r),"Next",0);
}
void app_draw(Canvas *c,Rect r,const App *a){
    Rect prior=c->clip;c->clip=rect_intersect(prior,r);
    if(a->kind==APP_TERMINAL)draw_terminal(c,r,&a->data.terminal);
    else if(a->kind==APP_FILES)draw_files(c,r,&a->data.files);
    else{
        canvas_rect(c,r,DARK);
        canvas_text(c,(Rect){r.x+8,r.y+8,r.w-16,r.h-16},a->data.monitor.text,TEXT,1);
    }
    c->clip=prior;
}
int app_key(App *a,int ch){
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
    if(rect_has(files_back(r),x,y)){files_parent(f);return 1;}
    if(f->show_preview)return 0;
    unsigned rows=files_rows(r);
    if(rect_has(files_prev(r),x,y)){f->offset=f->offset>rows?f->offset-rows:0;return 1;}
    if(rect_has(files_next(r),x,y)){if(f->offset+rows<f->count)f->offset+=rows;return 1;}
    if(y>=r.y+34&&y<r.y+34+(int)rows*20){files_open(f,f->offset+(unsigned)(y-r.y-34)/20);return 1;}
    return 0;
}
int app_tick(App *a,uint64_t now){
    if(a->kind==APP_TERMINAL)return terminal_tick(&a->data.terminal);
    if(a->kind==APP_SYSTEM&&(now-a->data.monitor.updated>=2000||!a->data.monitor.updated)){
        monitor_refresh(&a->data.monitor,now);return 1;
    }
    return 0;
}
int app_busy(const App *a){return a->kind==APP_TERMINAL&&(a->data.terminal.child>0||a->data.terminal.out_fd>=0||a->data.terminal.exited);}
void app_cancel(App *a,int force){
    if(a->kind==APP_TERMINAL){a->data.terminal.closing=1;terminal_signal(&a->data.terminal,force?SIGKILL:SIGTERM);}
}
void app_dispose(App *a){
    if(a->kind==APP_TERMINAL){
        terminal_signal(&a->data.terminal,SIGKILL);close_out(&a->data.terminal);
        if(a->data.terminal.child>0){
            int status;(void)waitpid(a->data.terminal.child,&status,WNOHANG);
        }
    }
}
