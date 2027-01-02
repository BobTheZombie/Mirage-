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
#include <time.h>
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
    f->count=f->offset=f->show_preview=f->limited=0;f->selected=f->last_clicked=-1;f->edit=0;f->message[0]=0;
    DIR *d=opendir(f->path);
    if(!d){copy_text(f->message,sizeof f->message,"Cannot open directory");return;}
    struct dirent *e;
    /* Bound both stored entries and scanned records. */
    unsigned scan=0;
    for(;scan<2048;++scan){
        e=readdir(d);
        if(!e)break;
        if(!strcmp(e->d_name,".")||!strcmp(e->d_name,".."))continue;
        if((!f->hidden&&e->d_name[0]=='.')||!wm_launcher_match(e->d_name,f->filter))continue;
        if(strlen(e->d_name)>=sizeof f->entries[0].name){f->limited=1;continue;}
        if(f->count==FILE_CAP){f->limited=1;break;}
        FileEntry *a=&f->entries[f->count++];a->size=0;
        copy_text(a->name,sizeof a->name,e->d_name);a->type=e->d_type;
        {
            char path[PATH_CAP];struct stat st;
            if(join_path(path,sizeof path,f->path,a->name)&&lstat(path,&st)==0)
                {a->type=S_ISDIR(st.st_mode)?DT_DIR:S_ISREG(st.st_mode)?DT_REG:S_ISLNK(st.st_mode)?DT_LNK:DT_UNKNOWN;
                a->size=S_ISREG(st.st_mode)&&st.st_size>=0?(uint64_t)st.st_size:0;}
        }
    }
    if(scan==2048)f->limited=1;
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
/* A failed navigation leaves the current directory and history intact. */
static int files_go(Files *f,const char *path,int remember){
    if(path[0]!='/'||strlen(path)>=sizeof f->path){copy_text(f->message,sizeof f->message,"Enter an absolute path");return 0;}
    DIR *d=opendir(path);if(!d){copy_text(f->message,sizeof f->message,"Directory unavailable");return 0;}closedir(d);
    char dest[PATH_CAP];copy_text(dest,sizeof dest,path);
    if(remember&&strcmp(dest,f->path)){
        if(!f->history_count){copy_text(f->history[0],PATH_CAP,f->path);f->history_count=1;f->history_at=0;}
        f->history_count=f->history_at+1;
        if(f->history_count==FILE_HISTORY){memmove(f->history,f->history+1,(FILE_HISTORY-1)*PATH_CAP);--f->history_count;}
        f->history_at=f->history_count++;
        copy_text(f->history[f->history_at],PATH_CAP,dest);
    }
    copy_text(f->path,sizeof f->path,dest);f->filter[0]=0;files_list(f);return 1;
}
static void files_history(Files *f,int delta){
    if(f->show_preview){f->show_preview=0;return;}
    int next=(int)f->history_at+delta;
    if(next>=0&&(unsigned)next<f->history_count&&files_go(f,f->history[next],0))f->history_at=(unsigned)next;
}
static void files_parent(Files *f){
    if(f->show_preview){f->show_preview=0;return;}
    char parent[PATH_CAP];copy_text(parent,sizeof parent,f->path);size_t n=strlen(parent);
    while(n>1&&parent[n-1]=='/')parent[--n]=0;
    char *slash=strrchr(parent,'/');
    if(slash&&slash!=parent)*slash=0;
    else copy_text(parent,sizeof parent,"/");
    (void)files_go(f,parent,1);
}
static void files_open(Files *f,unsigned i){
    if(i>=f->count)return;
    char path[PATH_CAP];
    if(!join_path(path,sizeof path,f->path,f->entries[i].name)){
        copy_text(f->message,sizeof f->message,"Path too long");return;
    }
    struct stat st;
    if(lstat(path,&st)<0){copy_text(f->message,sizeof f->message,"Entry unavailable");return;}
    if(S_ISDIR(st.st_mode)){(void)files_go(f,path,1);return;}
    if(!S_ISREG(st.st_mode)){copy_text(f->message,sizeof f->message,"Only directories and regular files can be opened");return;}
    int fd=open(path,O_RDONLY|O_NOFOLLOW|O_NONBLOCK);
    if(fd<0){copy_text(f->message,sizeof f->message,"Cannot open file");return;}
    if(fstat(fd,&st)<0||!S_ISREG(st.st_mode)){
        close(fd);copy_text(f->message,sizeof f->message,"Not a regular file");return;
    }
    ssize_t n=read(fd,f->preview,sizeof f->preview-1);close(fd);
    if(n<0){copy_text(f->message,sizeof f->message,"Cannot read file");return;}
    int binary=0;for(ssize_t j=0;j<n;++j)if(f->preview[j]==0){binary=1;break;}
    if(binary){snprintf(f->preview,sizeof f->preview,"Binary file\nSize: %llu bytes\nNo text preview available.",(unsigned long long)st.st_size);f->show_preview=1;copy_text(f->message,sizeof f->message,f->entries[i].name);return;}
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
    if((mode==2||mode==3)&&(f->selected<0||(unsigned)f->selected>=f->count)){copy_text(f->message,sizeof f->message,"Select an item first");return;}
    f->edit=mode;f->input[0]=0;f->input_len=0;
    if(mode==4){copy_text(f->input,sizeof f->input,f->path);f->input_len=(unsigned)strlen(f->input);}
    if(mode==5){copy_text(f->input,sizeof f->input,f->filter);f->input_len=(unsigned)strlen(f->input);}
    if(mode==2){copy_text(f->input,sizeof f->input,f->entries[f->selected].name);f->input_len=(unsigned)strlen(f->input);}
}
static void file_commit(Files *f){
    char src[PATH_CAP],dst[PATH_CAP];int mode=f->edit,ok=0;f->edit=0;
    if(mode==4){(void)files_go(f,f->input,1);return;}
    if(mode==5){copy_text(f->filter,sizeof f->filter,f->input);files_list(f);return;}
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
    if(f->cut){
        if(lstat(f->clipboard,&st)||(!S_ISDIR(st.st_mode)&&!S_ISREG(st.st_mode)&&!S_ISLNK(st.st_mode))){
            copy_text(f->message,sizeof f->message,"Move source unavailable");f->copy_target[0]=0;return;
        }
        if(lstat(f->copy_target,&st)==0||errno!=ENOENT){
            copy_text(f->message,sizeof f->message,"Destination exists or is unavailable");f->copy_target[0]=0;return;
        }
        if(rename(f->clipboard,f->copy_target)==0){f->clipboard[0]=0;f->cut=0;files_list(f);copy_text(f->message,sizeof f->message,"Moved item");}
        else copy_text(f->message,sizeof f->message,"Move failed (check QFS and permissions)");
        f->copy_target[0]=0;return;
    }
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
    if(ch==12){file_edit(f,4);return 1;}
    if(ch==6){file_edit(f,5);return 1;}
    if(ch==3||ch==22||ch==24){/* Ctrl+C / Ctrl+V use checked clipboard operations. */
        if(ch==22)file_paste(f);else{char path[PATH_CAP];if(selected_path(f,path)){copy_text(f->clipboard,sizeof f->clipboard,path);f->cut=ch==24;copy_text(f->message,sizeof f->message,f->cut?"Cut item; browse then Paste":"Copied path; browse then Paste");}}
        return 1;
    }
    if(ch=='\b'){files_parent(f);return 1;}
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
/* The proc file is an immutable per-open kernel snapshot. Never interpret
 * the human-readable SSID column as markup, a command or an identifier.
 * The final hex column is the authoritative octet string. */
static const char *network_field(const char *snap,const char *key){
    size_t len=strlen(key);
    for(const char *p=snap;*p;){
        if(!strncmp(p,key,len))return p+len;
        const char *end=strchr(p,'\n');if(!end)break;p=end+1;
    }
    return 0;
}
static int network_value(const char *snap,const char *key,const char *value){
    const char *p=network_field(snap,key);size_t len=strlen(value);
    return p&&!strncmp(p,value,len)&&(p[len]=='\n'||!p[len]);
}
static int network_hex(char c){
    return c>='0'&&c<='9'?c-'0':c>='a'&&c<='f'?c-'a'+10:c>='A'&&c<='F'?c-'A'+10:-1;
}
static int network_bss_line(const char *p,size_t len,NetworkBss *b){
    char line[512];if(len<18||len>=sizeof line)return 0;
    memcpy(line,p,len);line[len]=0;p=line;
    for(int i=0;i<17;++i)if(i%3==2?p[i]!=':':network_hex(p[i])<0)return 0;
    memcpy(b->bssid,p,17);b->bssid[17]=0;p+=17;
    if(strncmp(p," ch=",4))return 0;
    p+=4;char *end;long ch=strtol(p,&end,10);
    if(end==p||ch<1||ch>11||strncmp(end," rssi=",6))return 0;
    p=end+6;long rssi=strtol(p,&end,10);
    if(end==p||rssi<-128||rssi>=0||strncmp(end," security=",10))return 0;
    p=end+10;const char *sep=strstr(p," ssid=");if(!sep)return 0;
    size_t sec=(size_t)(sep-p);
    if(sec>=sizeof b->security)return 0;
    memcpy(b->security,p,sec);b->security[sec]=0;
    if(strcmp(b->security,"open")&&strcmp(b->security,"privacy")&&strcmp(b->security,"WPA")&&strcmp(b->security,"RSN"))return 0;
    p=sep+6;const char *hex=0;
    while((p=strstr(p," hex="))!=0){hex=p+5;p+=5;}
    if(!hex)return 0;
    size_t n=strlen(hex);if(n>64||n%2)return 0;
    static const char digits[]="0123456789abcdef";
    size_t out=0;
    for(size_t i=0;i<n;i+=2){
        int hi=network_hex(hex[i]),lo=network_hex(hex[i+1]);if(hi<0||lo<0)return 0;
        unsigned v=(unsigned)(hi*16+lo);
        if(v>=32&&v<=126&&v!='\\')b->ssid[out++]=(char)v;
        else{b->ssid[out++]='\\';b->ssid[out++]='x';b->ssid[out++]=digits[v>>4];b->ssid[out++]=digits[v&15];}
    }
    b->ssid[out]=0;b->hidden=!n;if(!n)copy_text(b->ssid,sizeof b->ssid,"Hidden network");
    b->channel=(int)ch;b->rssi=(int)rssi;return 1;
}
void network_parse(Network *n,const char *snap){
    char chosen[18]={0};
    if(n->selected>=0&&(unsigned)n->selected<n->count)copy_text(chosen,sizeof chosen,n->bss[n->selected].bssid);
    n->selected=-1;n->count=0;n->complete=0;
    n->detected=network_value(snap,"ax200_detected: ","true");
    n->live=network_value(snap,"wifi_transport: ","host-command-ready");
    if(!n->live)n->connected=0;
    n->quarantined=network_value(snap,"ax200_dma_quarantined: ","true");
    n->prepared=n->live&&(network_value(snap,"ax200_peer_stage: ","management-queue-ready-unassociated")||
        network_value(snap,"ax200_peer_stage: ","management-queue-awaiting-tx-proof"));
    if(n->prepared){
        const char *peer=network_field(snap,"ax200_peer_bssid: ");
        if(peer&&strlen(peer)>=18&&peer[17]=='\n'){memcpy(chosen,peer,17);chosen[17]=0;}else chosen[0]=0;
    }
    n->ready=n->live&&(network_value(snap,"access_point_scan: ","passive-ready")||network_value(snap,"access_point_scan: ","passive-complete"));
    const char *stage=network_field(snap,"ax200_scan_stage: ");
    n->stage[0]=0;
    if(stage){
        const char *end=strchr(stage,'\n');size_t len=end?(size_t)(end-stage):strlen(stage);
        if(len>=sizeof n->stage)len=sizeof n->stage-1;
        memcpy(n->stage,stage,len);n->stage[len]=0;
    }
    if(!n->live||!network_value(snap,"access_point_scan: ","passive-complete")||strcmp(n->stage,"complete")){n->offset=0;return;}
    const char *expected=network_field(snap,"ax200_scan_count: ");char *end=0;
    if(!expected)return;
    long count=strtol(expected,&end,10);
    if(end==expected||(*end!='\n'&&*end)||count<0||count>NETWORK_BSS_CAP)return;
    for(const char *p=snap;*p;){
        const char *line_end=strchr(p,'\n');if(!line_end)break;
        if(!strncmp(p,"ax200_bss: ",11)){
            NetworkBss item={0};
            if(n->count>=NETWORK_BSS_CAP||!network_bss_line(p+11,(size_t)(line_end-p-11),&item)){n->count=0;return;}
            for(unsigned i=0;i<n->count;++i)if(!strcmp(n->bss[i].bssid,item.bssid)){n->count=0;return;}
            n->bss[n->count++]=item;
        }
        p=line_end+1;
    }
    if(n->count!=(unsigned)count){n->count=0;return;}
    n->complete=1;
    for(unsigned i=0;i<n->count;++i)if(!strcmp(chosen,n->bss[i].bssid))n->selected=(int)i;
    if(n->offset>=n->count)n->offset=0;
}
void network_refresh(Network *n,uint64_t now){
    n->updated=now;
    n->present=snapshot("/proc/network",n->hardware,sizeof n->hardware)==0;
    if(!n->present)copy_text(n->hardware,sizeof n->hardware,"Kernel network diagnostics unavailable.");
    network_parse(n,n->hardware);
    const char *fw="/usr/lib/firmware/iwlwifi-cc-a0-72.ucode";
    int fd=open(fw,O_RDONLY|O_NOFOLLOW);
    unsigned char header[88];struct stat st;
    n->firmware_ready=fd>=0&&fstat(fd,&st)==0&&S_ISREG(st.st_mode)&&st.st_size>88&&st.st_size<=16*1024*1024&&
        read(fd,header,sizeof header)==(ssize_t)sizeof header&&!memcmp(header,"\0\0\0\0IWL\n",8);
    if(fd>=0)close(fd);
    copy_text(n->firmware,sizeof n->firmware,n->firmware_ready?"AX200 firmware staged":"AX200 firmware missing or invalid");
    copy_text(n->supplicant,sizeof n->supplicant,n->live?"Select a WPA2-Personal network":
        access("/usr/sbin/wpa_supplicant",X_OK)==0?"Supplicant present; transport not ready":access("/usr/bin/wpa_passphrase",X_OK)==0?"WPA key tool installed; backend pending":"WPA supplicant not installed");
}
/* Direct fixed argv, no shell and no SSID input. The existing privileged
 * mirage-wifi ABI remains the sole hardware authorizer. */
enum NetworkJob{NET_ENABLE=1,NET_SCAN,NET_DISABLE,NET_PREPARE,NET_CONNECT};
static void network_clear_password(Network *n){
    volatile char *p=n->password;for(unsigned i=0;i<sizeof n->password;++i)p[i]=0;
    n->password_len=0;n->password_prompt=0;
}
static int network_can_connect(const Network *n){
    return n->child<=0&&!n->closing&&!n->quarantined&&n->live&&n->complete&&n->selected>=0&&
        (unsigned)n->selected<n->count&&!n->bss[n->selected].hidden&&!strcmp(n->bss[n->selected].security,"RSN");
}
static void network_disconnect(Network *n){
    if(n->job==NET_CONNECT&&n->control_fd>=0){close(n->control_fd);n->control_fd=-1;}
    network_clear_password(n);
}
static int network_start(Network *n,int job){
    if(n->child>0||n->closing||n->quarantined)return 0;
    if(job==NET_ENABLE&&(!n->detected||n->live||!n->firmware_ready))return 0;
    if(job==NET_SCAN&&(!n->live||!n->ready||n->prepared))return 0;
    if(job==NET_DISABLE&&!n->live)return 0;
    if(job==NET_PREPARE&&(!n->live||!n->complete||n->prepared||n->selected<0||(unsigned)n->selected>=n->count||n->bss[n->selected].hidden))return 0;
#ifdef __MIRAGE__
    if(job==NET_CONNECT){
        if(!network_can_connect(n)||n->password_len<8||n->password_len>63)return 0;
        int in[2],out[2];
        if(pipe2(in,O_CLOEXEC)<0){network_clear_password(n);return 1;}
        if(pipe2(out,O_CLOEXEC)<0){close(in[0]);close(in[1]);network_clear_password(n);return 1;}
        int flags=fcntl(out[0],F_GETFL);
        if(flags<0||fcntl(out[0],F_SETFL,flags|O_NONBLOCK)<0){close(in[0]);close(in[1]);close(out[0]);close(out[1]);network_clear_password(n);return 1;}
        unsigned len=n->password_len;n->password[len]='\n';
        ssize_t sent=write(in[1],n->password,len+1);network_clear_password(n);
        if(sent!=(ssize_t)(len+1)){close(in[0]);close(in[1]);close(out[0]);close(out[1]);return 1;}
        pid_t pid=fork();
        if(pid==0){
            close(in[1]);close(out[0]);if(dup2(in[0],0)<0||dup2(out[1],1)<0)_exit(126);
            close(in[0]);close(out[1]);int dev=open("/dev/null",O_RDWR);if(dev>=0){(void)dup2(dev,2);if(dev>2)close(dev);}
            char *argv[]={"mirage-wifi","connect",n->bss[n->selected].bssid,0};
            execv("/usr/bin/mirage-wifi",argv);_exit(127);
        }
        close(in[0]);close(out[1]);
        if(pid<0){close(in[1]);close(out[0]);copy_text(n->message,sizeof n->message,"Could not start Wi-Fi session");return 1;}
        n->control_fd=in[1];n->status_fd=out[0];n->status_len=0;n->connected=0;n->child=pid;n->job=job;
        copy_text(n->message,sizeof n->message,"Connecting...");return 1;
    }
    pid_t pid=fork();
    if(pid==0){
        int fd=open("/dev/null",O_RDWR);
        if(fd>=0){(void)dup2(fd,0);(void)dup2(fd,1);(void)dup2(fd,2);if(fd>2)close(fd);}
        else{close(0);close(1);close(2);}
        char *argv[]={"mirage-wifi",job==NET_ENABLE?"enable":job==NET_SCAN?"scan":job==NET_PREPARE?"prepare":"disable",job==NET_PREPARE?n->bss[n->selected].bssid:0,0};
        execv("/usr/bin/mirage-wifi",argv);_exit(127);
    }
    if(pid<0){copy_text(n->message,sizeof n->message,"Could not start wireless service");return 1;}
    n->child=pid;n->job=job;n->message[0]=0;
    if(job==NET_SCAN||job==NET_DISABLE){n->count=0;n->selected=-1;n->complete=0;n->offset=0;}
#else
    if(job==NET_CONNECT)network_clear_password(n);
    copy_text(n->message,sizeof n->message,"Wireless commands require Mirage");
#endif
    return 1;
}
static int network_tick(Network *n,uint64_t now){
    if(n->child>0){
        int changed=0;
        if(n->job==NET_CONNECT&&n->status_fd>=0){
            char buf[256];ssize_t z=read(n->status_fd,buf,sizeof buf);
            if(z>0)for(ssize_t i=0;i<z;++i){
                unsigned char c=(unsigned char)buf[i];
                if(c=='\n'){
                    n->status_line[n->status_len]=0;
                    if(!strncmp(n->status_line,"CONNECTED ",10)){n->connected=1;copy_text(n->lease_line,sizeof n->lease_line,n->status_line+10);}
                    if(!strncmp(n->status_line,"ERROR ",6))n->connected=0;
                    if(!strcmp(n->status_line,"DISCONNECTED")){n->connected=0;if(strncmp(n->message,"ERROR ",6))copy_text(n->message,sizeof n->message,"Disconnected");}
                    else copy_text(n->message,sizeof n->message,n->status_line);
                    n->status_len=0;changed=1;
                }else if(c>=32&&c<127&&n->status_len<sizeof n->status_line-1)n->status_line[n->status_len++]=(char)c;
            }
            if(now-n->updated>=2000){network_refresh(n,now);changed=1;}
        }
        int status=0;pid_t got=waitpid(n->child,&status,WNOHANG);
        if(got==0||(got<0&&errno==EINTR))return changed;
        int job=n->job,ok=got==n->child&&WIFEXITED(status)&&WEXITSTATUS(status)==0;
        if(job==NET_CONNECT){
            network_disconnect(n);if(n->status_fd>=0){close(n->status_fd);n->status_fd=-1;}n->connected=0;
        }
        n->child=0;n->job=0;
        if(n->closing)return 1;
        network_refresh(n,now);
        if(job==NET_CONNECT){if(strncmp(n->message,"ERROR ",6))copy_text(n->message,sizeof n->message,ok?"Disconnected":"Connection ended; see Details");}
        else if(ok&&job==NET_SCAN&&n->complete)copy_text(n->message,sizeof n->message,n->count?"Scan complete; select a network":"Scan complete; no access points received");
        else if(ok&&job==NET_ENABLE&&n->live)copy_text(n->message,sizeof n->message,n->ready?"Wi-Fi enabled; ready to scan":"Firmware running; scan API unsupported");
        else if(ok&&job==NET_PREPARE&&n->prepared)copy_text(n->message,sizeof n->message,"Peer selected; authentication and TX verification pending");
        else if(ok&&job==NET_DISABLE&&!n->live)copy_text(n->message,sizeof n->message,"Wi-Fi stopped");
        else copy_text(n->message,sizeof n->message,"Wireless command failed; open Details for driver status");
        return 1;
    }
    if(now-n->updated>=2000||!n->updated){network_refresh(n,now);return 1;}
    return 0;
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
static Rect settings_tab(Rect r,int n){int step=(r.w-20)/3;return (Rect){r.x+10+n*step,r.y+8,step-4,30};}
static Rect settings_content(Rect r){return (Rect){r.x,r.y+48,r.w,r.h-48};}
static Rect theme_item(Rect r,int n){int step=(r.w-28)/3;return (Rect){r.x+14+n*step,r.y+60,step-8,66};}
static Rect accent_item(Rect r,int n){int step=(r.w-28)/4;return (Rect){r.x+14+n*step,r.y+165,step-8,34};}
static Rect glass_item(Rect r){return (Rect){r.x+14,r.y+243,r.w-28,36};}
static int settings_click(Settings *s,Rect r,int x,int y){
    for(int n=0;n<3;++n)if(rect_has(settings_tab(r,n),x,y)){s->page=n;return 1;}
    r=settings_content(r);
    if(s->page==0){
        for(int n=0;n<3;++n)if(rect_has(theme_item(r,n),x,y)){desktop_style.wallpaper=(unsigned)n;return 1;}
        for(int n=0;n<4;++n)if(rect_has(accent_item(r,n),x,y)){desktop_style.accent=(unsigned)n;return 1;}
        if(rect_has(glass_item(r),x,y)){desktop_style.glass=!desktop_style.glass;return 1;}
        return 0;
    }
    if(s->page==2)return 0;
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
    else if(kind==APP_NETWORK){a->data.network.selected=-1;a->data.network.control_fd=-1;a->data.network.status_fd=-1;network_refresh(&a->data.network,0);}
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
static Rect nav_button(Rect r,int n){return (Rect){r.x+10+n*36,r.y+9,32,30};}
static Rect location_box(Rect r){return (Rect){r.x+120,r.y+9,r.w-130,30};}
static Rect files_prev(Rect r){return (Rect){r.x+r.w-120,r.y+r.h-32,52,25};}
static Rect files_next(Rect r){return (Rect){r.x+r.w-62,r.y+r.h-32,52,25};}
static int toolbar_rows(Rect r){return r.w<550?2:1;}
static Rect file_tool(Rect r,int i){
    int cols=toolbar_rows(r)==2?4:8,step=(r.w-20)/cols;
    return (Rect){r.x+10+(i%cols)*step,r.y+45+(i/cols)*30,step-4,26};
}
static const char *const places[]={"/","/root","/home","/usr","/etc","/tmp","/proc","/dev"};
static const char *const place_names[]={"Computer","Root home","Home","Applications","Settings","Temporary","System","Devices"};
static int sidebar_width(Rect r){return r.w>=640?156:0;}
static int list_y(Rect r){return r.y+52+toolbar_rows(r)*30;}
static Rect list_box(Rect r){int side=sidebar_width(r);return (Rect){r.x+10+side,list_y(r)+24,r.w-20-side,r.y+r.h-36-list_y(r)-24};}
static Rect place_box(Rect r,int i){return (Rect){r.x+8,list_y(r)+24+i*28,sidebar_width(r)-14,26};}
static unsigned file_cols(Rect r,const Files *f){int cols=list_box(r).w/122;return f->grid&&cols>0?(unsigned)cols:1;}
static unsigned files_rows(Rect r,const Files *f){Rect b=list_box(r);int n=b.h/(f->grid?82:32);return n>0?(unsigned)n:0;}
static unsigned file_page(Rect r,const Files *f){return file_cols(r,f)*files_rows(r,f);}
static Rect entry_box(Rect r,const Files *f,unsigned n){
    Rect b=list_box(r);unsigned cols=file_cols(r,f);int step=b.w/(int)cols,ht=f->grid?82:32;
    return (Rect){b.x+(int)(n%cols)*step,b.y+(int)(n/cols)*ht,step-3,ht-3};
}
static int file_hit(Rect r,const Files *f,int x,int y){
    for(unsigned n=0;n<file_page(r,f)&&f->offset+n<f->count;++n)if(rect_has(entry_box(r,f,n),x,y))return (int)(f->offset+n);
    return -1;
}
static void file_size(char *out,size_t cap,const FileEntry *e){
    if(e->type!=DT_REG){copy_text(out,cap,e->type==DT_DIR?"Folder":e->type==DT_LNK?"Link":"Device");return;}
    if(e->size>=1024*1024)snprintf(out,cap,"%llu MiB",(unsigned long long)(e->size/(1024*1024)));
    else if(e->size>=1024)snprintf(out,cap,"%llu KiB",(unsigned long long)(e->size/1024));
    else snprintf(out,cap,"%llu B",(unsigned long long)e->size);
}
static void draw_files(Canvas *c,Rect r,const Files *f){
    canvas_alpha(c,r,DARK,desktop_style.glass?232:255);
    canvas_button(c,nav_button(r,0),"<",0);canvas_button(c,nav_button(r,1),">",0);canvas_button(c,nav_button(r,2),"Up",0);
    Rect loc=location_box(r);canvas_round(c,loc,9,CARD,255);
    canvas_text(c,(Rect){loc.x+11,loc.y+6,loc.w-20,20},f->path,TEXT,1);
    if(f->show_preview){
        canvas_text(c,(Rect){r.x+12,r.y+48,r.w-24,24},f->message,ACCENT,1);
        canvas_mono(c,(Rect){r.x+12,r.y+78,r.w-24,r.h-80},f->preview,TEXT);
        return;
    }
    static const char *tools[]={"New folder","Rename","Copy","Paste","Delete","Find","Refresh","Grid"};
    for(int i=0;i<8;++i)canvas_button(c,file_tool(r,i),i==7&&f->grid?"List":tools[i],i==5&&f->filter[0]);
    int side=sidebar_width(r);Rect b=list_box(r);
    if(side){
        canvas_round(c,(Rect){r.x+6,list_y(r)-2,side-9,r.y+r.h-40-list_y(r)},10,CARD,160);
        canvas_text(c,(Rect){r.x+17,list_y(r)+1,side-26,20},"Places",MUTED,1);
        for(int n=0;n<8;++n){
            Rect pb=place_box(r,n);if(pb.y+pb.h>r.y+r.h-36)break;
            if(!strcmp(f->path,places[n]))canvas_round(c,pb,7,ACCENT,55);
            canvas_icon(c,(Rect){pb.x+6,pb.y+4,18,18},n==0?ICON_WAYLAND:n==6?ICON_SYSTEM:ICON_FOLDER);
            canvas_text(c,(Rect){pb.x+31,pb.y+5,pb.w-34,18},place_names[n],TEXT,1);
        }
    }
    char heading[160];snprintf(heading,sizeof heading,f->filter[0]?"Results: %s":"Name",f->filter);
    canvas_text(c,(Rect){b.x+8,b.y-22,b.w-110,20},heading,MUTED,1);
    if(!f->grid)canvas_text(c,(Rect){b.x+b.w-93,b.y-22,90,20},"Size / type",MUTED,1);
    for(unsigned n=0;n<file_page(r,f)&&n+f->offset<f->count;++n){
        const FileEntry *e=&f->entries[f->offset+n];Rect item=entry_box(r,f,n);
        if(f->selected==(int)(n+f->offset))canvas_round(c,item,8,ACCENT,72);
        else if(f->grid||!(n&1))canvas_round(c,item,8,CARD,145);
        enum Icon icon=e->type==DT_DIR?ICON_FOLDER:ICON_FILE;
        if(f->grid){
            canvas_icon(c,(Rect){item.x+(item.w-36)/2,item.y+6,36,36},icon);
            canvas_text(c,(Rect){item.x+8,item.y+46,item.w-16,30},e->name,TEXT,1);
        }else{
            char size[40];file_size(size,sizeof size,e);
            canvas_icon(c,(Rect){item.x+6,item.y+3,23,23},icon);
            canvas_text(c,(Rect){item.x+38,item.y+6,item.w-137,19},e->name,TEXT,1);
            canvas_text(c,(Rect){item.x+item.w-90,item.y+6,84,19},size,MUTED,1);
        }
    }
    if(!f->count)canvas_text(c,(Rect){b.x+8,b.y+12,b.w-16,24},f->filter[0]?"No matching items":"No items",MUTED,1);
    char count[96];snprintf(count,sizeof count,"%u items%s  |  %s",f->count,f->limited?"+":"",f->hidden?"Hidden shown":"Hidden off");
    canvas_text(c,(Rect){r.x+12,r.y+r.h-27,r.w-136,20},f->message[0]?f->message:count,MUTED,1);
    canvas_button(c,files_prev(r),"Prev",0);canvas_button(c,files_next(r),"Next",0);
    if(f->edit){
        Rect box={r.x+12,r.y+(r.h-114)/2,r.w-24,114};
        canvas_shadow(c,box,12);canvas_glass(c,box,12,PANEL,250);
        const char *label=f->edit==1?"New folder":f->edit==2?"Rename item":f->edit==3?"Delete selected item?":f->edit==4?"Go to location":"Find in this folder";
        canvas_text(c,(Rect){box.x+12,box.y+9,box.w-24,24},label,TEXT,1);
        if(f->edit!=3){canvas_round(c,(Rect){box.x+12,box.y+38,box.w-24,32},7,DARK,255);canvas_text(c,(Rect){box.x+20,box.y+44,box.w-40,22},f->input,ACCENT,1);}
        else canvas_text(c,(Rect){box.x+12,box.y+38,box.w-24,30},"Only files or empty folders.",MUTED,1);
        canvas_text(c,(Rect){box.x+12,box.y+83,box.w-24,20},"Enter confirms  |  Esc cancels",ACCENT,1);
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
    if(a->kind==APP_FILES){a->data.files.page_items=file_page(r,&a->data.files);return;}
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
static Rect network_toggle(Rect r){return (Rect){r.x+r.w-114,r.y+8,104,32};}
static Rect network_scan(Rect r){return (Rect){r.x+r.w-208,r.y+8,86,32};}
static Rect network_details(Rect r){return (Rect){r.x+10,r.y+r.h-35,98,28};}
static Rect network_prepare(Rect r){return (Rect){r.x+116,r.y+r.h-35,108,28};}
static Rect network_prev(Rect r){return (Rect){r.x+r.w-108,r.y+r.h-35,45,28};}
static Rect network_next(Rect r){return (Rect){r.x+r.w-57,r.y+r.h-35,47,28};}
static unsigned network_page(Rect r){return r.h>162?(unsigned)(r.h-162)/37:0;}
static Rect network_row(Rect r,unsigned row){return (Rect){r.x+10,r.y+93+(int)row*37,r.w-20,34};}
static void net_button(Canvas *c,Rect r,const char *label,int enabled,int active){
    if(enabled)canvas_button(c,r,label,active);
    else{
        canvas_round(c,r,8,CARD,120);
        canvas_text(c,(Rect){r.x+8,r.y+7,r.w-16,r.h-10},label,MUTED,1);
    }
}
static void draw_network(Canvas *c,Rect r,const Network *n){
    canvas_alpha(c,r,DARK,desktop_style.glass?238:255);
    canvas_text(c,(Rect){r.x+12,r.y+8,r.w-228,28},"Wi-Fi",TEXT,2);
    int idle=n->child<=0&&!n->quarantined&&!n->closing&&!n->password_prompt;
    net_button(c,network_scan(r),n->connected?"Test":n->job==NET_SCAN?"Scanning":"Scan",(n->connected&&n->control_fd>=0)||(idle&&n->ready&&!n->prepared),0);
    net_button(c,network_toggle(r),n->job==NET_CONNECT?"Disconnect":n->job==NET_ENABLE?"Enabling":n->job==NET_DISABLE?"Stopping":n->live?"Turn off":!strncmp(n->message,"ERROR ",6)?"Retry":"Enable",(n->job==NET_CONNECT&&n->control_fd>=0)||(idle&&(n->live||(n->detected&&n->firmware_ready))),n->live);
    const char *status=n->connected?"Intel AX200 / Connected":n->job==NET_CONNECT?"Intel AX200 / Connecting":n->quarantined?"DMA quarantined; reboot required":
        n->job==NET_ENABLE?"Starting AX200 firmware...":n->job==NET_SCAN?"Listening for access points on 2.4 GHz...":
        n->job==NET_PREPARE?"Preparing selected peer...":n->job==NET_DISABLE?"Safely stopping wireless device...":!n->present?"Kernel network diagnostics unavailable":
        !n->detected?"Intel AX200 not detected":!n->live?n->firmware:"Intel AX200  /  Not connected";
    canvas_text(c,(Rect){r.x+12,r.y+44,r.w-24,22},status,n->live?ACCENT:TEXT,1);
    const char *note=n->message[0]?n->message:n->prepared?"Peer selected; authentication and TX verification pending":n->live&&!n->ready?"Firmware scan API unsupported; see Details":n->live?n->supplicant:"Enable the wireless adapter to discover networks";
    canvas_text(c,(Rect){r.x+12,r.y+66,r.w-24,21},note,MUTED,1);
    net_button(c,network_details(r),n->details?"Networks":"Details",1,n->details);
    if(n->details){
        canvas_mono(c,(Rect){r.x+12,r.y+93,r.w-24,r.h-137},n->hardware,TEXT);
        return;
    }
    if(n->password_prompt){
        canvas_text(c,(Rect){r.x+16,r.y+99,r.w-32,26},"WPA2-Personal  /  Wi-Fi password",TEXT,1);
        if(n->selected>=0&&(unsigned)n->selected<n->count)canvas_text(c,(Rect){r.x+16,r.y+130,r.w-32,22},n->bss[n->selected].ssid,ACCENT,1);
        canvas_round(c,(Rect){r.x+16,r.y+158,r.w-32,40},8,CARD,255);
        char mask[65];unsigned z=n->password_len<64?n->password_len:64;memset(mask,'*',z);mask[z]=0;
        canvas_text(c,(Rect){r.x+26,r.y+168,r.w-52,22},z?mask:"Enter password (8-63 characters)",TEXT,1);
        net_button(c,network_prepare(r),"Connect",n->password_len>=8,1);
        net_button(c,network_next(r),"Cancel",1,0);
        return;
    }
    unsigned page=network_page(r);
    for(unsigned row=0;row<page&&n->offset+row<n->count;++row){
        unsigned i=n->offset+row;const NetworkBss *b=&n->bss[i];Rect rr=network_row(r,row);
        canvas_round(c,rr,8,(int)i==n->selected?ACCENT:CARD,(int)i==n->selected?80:112);
        int bars=b->rssi==-128?0:b->rssi>=-55?4:b->rssi>=-67?3:b->rssi>=-80?2:1;
        for(int j=0;j<4;++j)canvas_round(c,(Rect){rr.x+9+5*j,rr.y+26-(5+j*4),4,5+j*4},1,j<bars?ACCENT:MUTED,j<bars?255:90);
        canvas_text(c,(Rect){rr.x+36,rr.y+4,rr.w-148,18},b->ssid,TEXT,1);
        char info[96];snprintf(info,sizeof info,"%s  /  Ch %d",b->bssid,b->channel);
        canvas_text(c,(Rect){rr.x+36,rr.y+18,rr.w-148,15},info,MUTED,1);
        char right[48];
        if(b->rssi==-128)snprintf(right,sizeof right,"%s",b->security);
        else snprintf(right,sizeof right,"%s %d dBm",b->security,b->rssi);
        canvas_text(c,(Rect){rr.x+rr.w-110,rr.y+9,104,20},right,TEXT,1);
    }
    if(!n->count){
        const char *empty=n->job==NET_SCAN?"Scanning...":n->complete?"No access points received":n->live?"Choose Scan to discover networks":n->quarantined?"DMA quarantined; reboot required":!strncmp(n->message,"ERROR ",6)?"Adapter stopped after failure; press Retry, then Scan":"Wi-Fi is off";
        canvas_text(c,(Rect){r.x+16,r.y+106,r.w-32,24},empty,MUTED,1);
    }
    if(r.h>=162){
        char selected[180];
        if(n->connected)snprintf(selected,sizeof selected,"%s",n->lease_line);
        else if(n->selected>=0&&(unsigned)n->selected<n->count){
            const NetworkBss *b=&n->bss[n->selected];
            snprintf(selected,sizeof selected,"Selected: %s  |  %s",b->ssid,n->connected?"Connected":n->job==NET_CONNECT?"Connecting":n->prepared?"Authentication pending":"Not associated");
        }else snprintf(selected,sizeof selected,"%u networks  |  %s",n->count,n->complete?"Scan complete":"Not associated");
        canvas_text(c,(Rect){r.x+12,r.y+r.h-65,r.w-24,22},selected,n->selected>=0?ACCENT:MUTED,1);
    }
    
    if(r.w>=350)net_button(c,network_prepare(r),n->job==NET_CONNECT?"Disconnect":"Connect",n->job==NET_CONNECT||network_can_connect(n),n->connected);
    net_button(c,network_prev(r),"Prev",n->offset>0,0);
    net_button(c,network_next(r),"Next",page&&n->offset+page<n->count,0);
}
static int network_click(Network *n,Rect r,int x,int y){
    unsigned page=network_page(r);n->page=page;
    if(n->password_prompt){
        if(rect_has(network_next(r),x,y)){network_clear_password(n);return 1;}
        if(rect_has(network_prepare(r),x,y)&&n->password_len>=8)return network_start(n,NET_CONNECT);
        return 0;
    }
    if(n->job==NET_CONNECT&&(rect_has(network_toggle(r),x,y)||rect_has(network_prepare(r),x,y))){network_disconnect(n);copy_text(n->message,sizeof n->message,"Disconnecting...");return 1;}
    if(rect_has(network_toggle(r),x,y))return network_start(n,n->live?NET_DISABLE:NET_ENABLE);
    if(rect_has(network_scan(r),x,y)){
        if(n->connected&&n->control_fd>=0){if(write(n->control_fd,"test\n",5)==5)copy_text(n->message,sizeof n->message,"Testing DNS and TCP...");return 1;}
        return network_start(n,NET_SCAN);
    }
    if(rect_has(network_details(r),x,y)){n->details=!n->details;return 1;}
    if(n->details||n->child>0)return 0;
    if(r.w>=350&&rect_has(network_prepare(r),x,y)&&network_can_connect(n)){network_clear_password(n);n->password_prompt=1;return 1;}
    if(rect_has(network_prev(r),x,y)&&n->offset){n->offset=n->offset>page?n->offset-page:0;return 1;}
    if(rect_has(network_next(r),x,y)&&page&&n->offset+page<n->count){n->offset+=page;return 1;}
    if(n->prepared)return 0;
    for(unsigned row=0;row<page&&n->offset+row<n->count;++row)
        if(rect_has(network_row(r,row),x,y)){n->selected=(int)(n->offset+row);return 1;}
    return 0;
}
static void draw_settings(Canvas *c,Rect r,const Settings *s){
    canvas_alpha(c,r,DARK,desktop_style.glass?232:255);
    static const char *tabs[]={"Appearance","Sound & Power","About"};
    for(int n=0;n<3;++n)canvas_button(c,settings_tab(r,n),tabs[n],s->page==n);
    r=settings_content(r);
    if(s->page==0){
        static const char *names[]={"Glacier","Dusk","Forest"};
        static const uint32_t swatches[][2]={{RGB(32,139,165),RGB(96,65,190)},{RGB(173,70,130),RGB(75,85,182)},{RGB(37,139,110),RGB(29,81,135)}};
        static const char *accents[]={"Ice","Lilac","Coral","Mint"};
        static const uint32_t colors[]={RGB(120,220,232),RGB(183,158,255),RGB(250,163,132),RGB(132,226,173)};
        canvas_text(c,(Rect){r.x+14,r.y+8,r.w-28,29},"Personalize Aurora",TEXT,2);
        canvas_text(c,(Rect){r.x+14,r.y+38,r.w-28,20},"Wallpaper",MUTED,1);
        for(int n=0;n<3;++n){
            Rect t=theme_item(r,n);canvas_round(c,t,11,desktop_style.wallpaper==(unsigned)n?ACCENT:BORDER,255);
            Rect in={t.x+2,t.y+2,t.w-4,t.h-4};canvas_round(c,in,9,swatches[n][0],255);
            canvas_round(c,(Rect){in.x+in.w/3,in.y+7,in.w-in.w/3,in.h-7},9,swatches[n][1],155);
            canvas_text(c,(Rect){t.x+10,t.y+39,t.w-20,20},names[n],TEXT,1);
        }
        canvas_text(c,(Rect){r.x+14,r.y+141,r.w-28,20},"Accent color",MUTED,1);
        for(int n=0;n<4;++n){
            Rect t=accent_item(r,n);canvas_button(c,t,accents[n],0);
            if(desktop_style.accent==(unsigned)n)canvas_round(c,(Rect){t.x,t.y+t.h-3,t.w,3},2,colors[n],255);
            canvas_round(c,(Rect){t.x+5,t.y+9,15,15},7,colors[n],255);
        }
        canvas_text(c,(Rect){r.x+14,r.y+216,r.w-28,20},"Window material",MUTED,1);
        canvas_button(c,glass_item(r),desktop_style.glass?"Frosted glass  /  Enabled":"Solid surfaces  /  Disabled",desktop_style.glass);
        return;
    }
    if(s->page==2){
        canvas_icon(c,(Rect){r.x+16,r.y+16,54,54},ICON_APPS);
        canvas_text(c,(Rect){r.x+84,r.y+18,r.w-96,30},"Mirage Aurora",TEXT,2);
        canvas_text(c,(Rect){r.x+84,r.y+50,r.w-96,22},"Native desktop",MUTED,1);
        canvas_text(c,(Rect){r.x+16,r.y+98,r.w-32,88},"CPU / SSE2 compositor\nQFS file manager\nNative window and Doom transport",TEXT,1);
        canvas_text(c,(Rect){r.x+16,r.y+204,r.w-32,65},"GPU and Wi-Fi readiness depend on kernel driver bring-up.",MUTED,1);return;
    }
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
    if(a->kind==APP_NETWORK){
        Network *n=&a->data.network;
        if(n->details||n->password_prompt||n->child>0||n->prepared||!n->count||(code!=0x4800&&code!=0x5000))return 0;
        int pos=n->selected+(code==0x4800?-1:1);
        if(pos<0)pos=0;
        if(pos>=(int)n->count)pos=(int)n->count-1;
        n->selected=pos;
        unsigned page=n->page?n->page:1;
        if((unsigned)pos<n->offset)n->offset=(unsigned)pos;
        if((unsigned)pos>=n->offset+page)n->offset=(unsigned)pos-page+1;
        return 1;
    }
    if(a->kind==APP_FILES){
        Files *f=&a->data.files;if(f->edit||f->srcfd>=0||f->show_preview)return 0;
        if(code==0x5300)return app_file_action(a,FILE_DELETE);
        if(code==0x0302)return app_file_action(a,FILE_RENAME);
        if(code==0x0305)return app_file_action(a,FILE_REFRESH);
        if(code==0x4800||code==0x5000||code==0x4900||code==0x5100){
            int page=(int)(f->page_items?f->page_items:1),delta=code==0x4800?-1:code==0x5000?1:code==0x4900?-page:page;
            int i=f->selected+delta;if(i<0)i=0;if(f->count&&i>=(int)f->count)i=(int)f->count-1;
            if((unsigned)i<f->count){f->selected=i;unsigned visible=f->page_items?f->page_items:1;if((unsigned)i<f->offset||(unsigned)i>=f->offset+visible)f->offset=(unsigned)i;}
            return 1;
        }
        return 0;
    }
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
    if(a->kind==APP_NETWORK){
        Network *n=&a->data.network;if(!n->password_prompt)return 0;
        if(ch==27||ch==3){network_clear_password(n);return 1;}
        if(ch==8||ch==127){if(n->password_len)n->password[--n->password_len]=0;return 1;}
        if(ch=='\n'||ch=='\r')return n->password_len>=8?network_start(n,NET_CONNECT):1;
        if(ch>=32&&ch<=126&&n->password_len<63){n->password[n->password_len++]=(char)ch;n->password[n->password_len]=0;return 1;}
        return 0;
    }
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
int app_file_action(App *a,enum FileAction action){
    if(a->kind!=APP_FILES)return 0;
    Files *f=&a->data.files;if(f->srcfd>=0||f->edit||f->show_preview)return 0;
    char path[PATH_CAP];
    switch(action){
    case FILE_OPEN:if(f->selected>=0)files_open(f,(unsigned)f->selected);else copy_text(f->message,sizeof f->message,"Select an item first");break;
    case FILE_NEW:file_edit(f,1);break;
    case FILE_RENAME:file_edit(f,2);break;
    case FILE_CUT:case FILE_COPY:if(selected_path(f,path)){copy_text(f->clipboard,sizeof f->clipboard,path);f->cut=action==FILE_CUT;copy_text(f->message,sizeof f->message,f->cut?"Cut item; browse then Paste":"Copied path; browse then Paste");}else copy_text(f->message,sizeof f->message,"Select an item first");break;
    case FILE_PASTE:file_paste(f);break;
    case FILE_DELETE:file_edit(f,3);break;
    case FILE_REFRESH:files_list(f);break;
    case FILE_HIDDEN:f->hidden=!f->hidden;files_list(f);break;
    case FILE_INFO:
        if(selected_path(f,path)){char size[40];file_size(size,sizeof size,&f->entries[f->selected]);snprintf(f->preview,sizeof f->preview,"Path: %s\nSize / type: %s\n",path,size);copy_text(f->message,sizeof f->message,"Item information");f->show_preview=1;}
        else copy_text(f->message,sizeof f->message,"Select an item first");
        break;
    }
    return 1;
}
int app_file_context(App *a,Rect r,int x,int y){
    if(a->kind!=APP_FILES||!rect_has(r,x,y))return 0;
    Files *f=&a->data.files;if(f->srcfd>=0||f->edit||f->show_preview)return 0;
    f->selected=file_hit(r,f,x,y);f->last_clicked=-1;return 1;
}
int app_click(App *a,Rect r,int x,int y){
    if(a->kind==APP_SETTINGS)return settings_click(&a->data.settings,r,x,y);
    if(a->kind==APP_NETWORK)return network_click(&a->data.network,r,x,y);
    if(a->kind!=APP_FILES)return 0;
    Files *f=&a->data.files;if(f->srcfd>=0||f->edit)return 0;
    if(rect_has(nav_button(r,0),x,y)){files_history(f,-1);return 1;}
    if(rect_has(nav_button(r,1),x,y)){files_history(f,1);return 1;}
    if(rect_has(nav_button(r,2),x,y)){files_parent(f);return 1;}
    if(f->show_preview)return 0;
    if(rect_has(location_box(r),x,y)){file_edit(f,4);return 1;}
    for(int i=0;i<8;++i)if(rect_has(file_tool(r,i),x,y)){
        static const enum FileAction actions[]={FILE_NEW,FILE_RENAME,FILE_COPY,FILE_PASTE,FILE_DELETE};
        if(i<5)return app_file_action(a,actions[i]);
        if(i==5)file_edit(f,5);
        else if(i==6)files_list(f);
        else{f->grid=!f->grid;f->offset=0;}
        return 1;
    }
    if(sidebar_width(r))for(int i=0;i<8;++i){Rect pb=place_box(r,i);if(pb.y+pb.h<=r.y+r.h-36&&rect_has(pb,x,y)){(void)files_go(f,places[i],1);return 1;}}
    unsigned page=file_page(r,f);f->page_items=page;
    if(rect_has(files_prev(r),x,y)){f->offset=f->offset>page?f->offset-page:0;return 1;}
    if(rect_has(files_next(r),x,y)){if(page&&f->offset+page<f->count)f->offset+=page;return 1;}
    int i=file_hit(r,f,x,y);
    if(i>=0){
        struct timespec ts;uint64_t now=0;
        if(!clock_gettime(CLOCK_MONOTONIC,&ts))now=(uint64_t)ts.tv_sec*1000+(uint64_t)ts.tv_nsec/1000000;
        if(now&&f->last_clicked==i&&now>=f->last_click&&now-f->last_click<=450){
            f->last_clicked=-1;files_open(f,(unsigned)i);
        }else{f->selected=i;f->last_clicked=i;f->last_click=now;f->message[0]=0;}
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
    if(a->kind==APP_NETWORK)return network_tick(&a->data.network,now);
    return 0;
}
int app_busy(const App *a){
    if(a->kind==APP_DOOM)return a->data.doom&&a->data.doom->pid>0;
    if(a->kind==APP_WAYLAND)return a->data.wayland&&a->data.wayland->pid>0;
    if(a->kind==APP_FILES)return a->data.files.srcfd>=0;
    if(a->kind==APP_NETWORK)return a->data.network.child>0;
    return a->kind==APP_TERMINAL&&(a->data.terminal.child>0||a->data.terminal.out_fd>=0||a->data.terminal.exited);
}
int app_closing(const App *a){if(a->kind==APP_NETWORK)return a->data.network.closing;if(a->kind==APP_DOOM)return a->data.doom&&a->data.doom->closing;return a->kind==APP_TERMINAL?a->data.terminal.closing:a->kind==APP_FILES?a->data.files.closing:a->kind==APP_WAYLAND&&a->data.wayland&&a->data.wayland->closing;}
void app_presented(App *a,uint32_t ms){
    if(a->kind==APP_WAYLAND&&a->data.wayland&&a->data.wayland->core.ready_callbacks)
        (void)wl_presented(&a->data.wayland->core,ms);
}
void app_cancel(App *a,int force){
    if(a->kind==APP_NETWORK){a->data.network.closing=1;network_disconnect(&a->data.network);return;} /* bounded kernel operation must finish */
    if(a->kind==APP_DOOM&&a->data.doom){doom_peer_cancel(a->data.doom);return;}
    if(a->kind==APP_FILES){a->data.files.closing=1;if(a->data.files.srcfd>=0)file_copy_end(&a->data.files,0);return;}
    if(a->kind==APP_WAYLAND&&a->data.wayland){peer_cancel(a->data.wayland);return;}
    if(a->kind==APP_TERMINAL){a->data.terminal.closing=1;terminal_signal(&a->data.terminal,force?SIGKILL:SIGTERM);}
}
void app_dispose(App *a){
    if(a->kind==APP_NETWORK){network_disconnect(&a->data.network);if(a->data.network.status_fd>=0&&a->data.network.job==NET_CONNECT)close(a->data.network.status_fd);if(a->data.network.child>0){int status;(void)waitpid(a->data.network.child,&status,WNOHANG);}return;}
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
