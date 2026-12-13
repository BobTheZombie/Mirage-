/* Native ring-3 acceptance program. Run manually in Terminator-rs. */
#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/ioctl.h>
#include <termios.h>
#include <setjmp.h>
#include <sys/wait.h>
#include <sys/times.h>
#include <time.h>
#include <unistd.h>
static volatile sig_atomic_t seen;
static volatile sig_atomic_t child_notices;
static void child_notice(int sig){if(sig==SIGCHLD)++child_notices;}
static void *never_started(void *p){return p;}
static void caught(int sig){seen=sig;}
static sigjmp_buf escape;
static void jump_handler(int sig){siglongjmp(escape,sig);}
static unsigned char alt_storage[SIGSTKSZ] __attribute__((aligned(16)));
static volatile sig_atomic_t nested_seen;
static void nested_handler(int sig){
    volatile unsigned char local=0;
    uintptr_t p=(uintptr_t)&local;
    assert(p>=(uintptr_t)alt_storage && p<(uintptr_t)alt_storage+sizeof alt_storage);
    stack_t state;assert(sigaltstack(0,&state)==0 && state.ss_flags==SS_ONSTACK);
    if(sig==SIGUSR1){nested_seen=1;assert(raise(SIGUSR2)==0);assert(nested_seen==2);nested_seen=3;}
    else {assert(sig==SIGUSR2 && nested_seen==1);nested_seen=2;}
}
int main(int argc,char **argv){
    if(argc==2 && !strcmp(argv[1],"--exec-child")){
        assert(getenv("MIRAGE_EXEC") && !strcmp(getenv("MIRAGE_EXEC"),"ok"));
        assert(getppid()>0);assert(umask(027)==027);return 23;
    }
    if(argc==3 && !strcmp(argv[1],"--exec-list-child")){
        assert(!strcmp(argv[0],"custom-argv0") && !strcmp(argv[2],"tail"));
        assert(getenv("MIRAGE_EXEC_LIST") && !strcmp(getenv("MIRAGE_EXEC_LIST"),"ok"));
        assert(!getenv("MIRAGE_EXEC_PARENT_ONLY"));
        return 24;
    }
    struct tms accounting;
    clock_t elapsed=times(&accounting);
    assert(elapsed>=0 && sysconf(_SC_CLK_TCK)==100);
    assert(sleep(0)==0);
    assert(alarm(0)==0);
    assert(alarm(10)==0);
    unsigned remaining_alarm=alarm(0);
    assert(remaining_alarm>0 && remaining_alarm<=10);
    assert(times(&accounting)>=elapsed);
    char *cwd=getcwd(0,0);assert(cwd&&cwd[0]=='/');free(cwd);
    assert(getgroups(0,0)>=0);
    FILE *input=fopen("/usr/bin/true","r");assert(input);
    int first=fgetc(input);assert(first!=EOF&&ungetc(first,input)==first);
    assert(fgetc(input)==first);assert(fclose(input)==0);
    assert(isatty(1));
    char tty_path[32];
    assert(ttyname_r(0,tty_path,sizeof tty_path)==0 && !strcmp(tty_path,"/dev/console"));
    assert(ttyname(1) && !strcmp(ttyname(1),tty_path));
    assert(ttyname_r(2,tty_path,1)==ERANGE);
    errno=0;assert(ttyname_r(-1,tty_path,sizeof tty_path)==EBADF && errno==0);
    int tty_fd=open(tty_path,O_RDWR|O_NOCTTY);assert(tty_fd>=0);
    assert(isatty(tty_fd) && (fcntl(tty_fd,F_GETFL)&O_ACCMODE)==O_RDWR);
    struct stat tty_st,tty_fd_st;
    assert(stat(tty_path,&tty_st)==0 && S_ISCHR(tty_st.st_mode));
    assert(fstat(tty_fd,&tty_fd_st)==0 && tty_st.st_ino==tty_fd_st.st_ino && tty_st.st_rdev==tty_fd_st.st_rdev);
    int tty_dup=dup(tty_fd);assert(tty_dup>=0 && ttyname(tty_dup) && !strcmp(ttyname(tty_dup),tty_path));
    assert(close(tty_dup)==0 && close(tty_fd)==0);
    int null_fd=open("/dev/null",O_RDONLY);assert(null_fd>=0);
    errno=0;assert(ttyname(null_fd)==NULL && errno==ENOTTY);
    assert(close(null_fd)==0);
    assert(getpgrp()>0 && getpgid(0)==getpgrp());
    assert(tcgetpgrp(1)>0);
    struct termios saved,mode,actual;
    assert(tcgetattr(0,&saved)==0);mode=saved;
    cfmakeraw(&mode);mode.c_lflag=ICANON|ECHO;mode.c_iflag=ICRNL;
    assert(tcsetattr(0,TCSANOW,&mode)==0);
    assert(tcgetattr(0,&actual)==0 && actual.c_lflag==mode.c_lflag);
    /* With VMIN=0, a zero VTIME returns immediately. A nonzero VTIME
       parks the reader, then returns zero on timeout without a key event. */
    char empty;
    cfmakeraw(&mode);
    mode.c_cc[VMIN]=0;
    assert(tcsetattr(0,TCSAFLUSH,&mode)==0);
    assert(read(0,&empty,1)==0);
    mode.c_cc[VTIME]=1;
    assert(tcsetattr(0,TCSANOW,&mode)==0);
    struct timespec t0,t1;
    assert(clock_gettime(CLOCK_MONOTONIC,&t0)==0);
    assert(read(0,&empty,1)==0);
    assert(clock_gettime(CLOCK_MONOTONIC,&t1)==0);
    assert((t1.tv_sec-t0.tv_sec)*1000000000LL+t1.tv_nsec-t0.tv_nsec>=100000000LL);
    assert(tcsetattr(0,TCSANOW,&saved)==0);
    assert(tcgetsid(0)>0 && tcdrain(1)==0);
    /* A background process must stop before reading or changing the tty.
       No keyboard input is required to observe either group signal. */
    for(int change=0;change<2;change++){
        pid_t job=fork();assert(job>=0);
        if(!job){
            assert(setpgid(0,0)==0);
            char byte;
            if(change){
                assert(tcsetattr(0,TCSANOW,&saved)==0);
                _exit(0);
            }
            read(0,&byte,1);
            _exit(98);
        }
        int stopped=0;
        assert(waitpid(job,&stopped,WUNTRACED)==job);
        assert(WIFSTOPPED(stopped) && WSTOPSIG(stopped)==(change?SIGTTOU:SIGTTIN));
        if(change){
            pid_t owner=getpgrp();
            assert(tcsetpgrp(0,job)==0 && tcgetpgrp(0)==job);
            assert(kill(-job,SIGCONT)==0);
            assert(waitpid(job,&stopped,0)==job && WIFEXITED(stopped) && WEXITSTATUS(stopped)==0);
            sigset_t block,old;
            sigemptyset(&block);sigaddset(&block,SIGTTOU);
            assert(sigprocmask(SIG_BLOCK,&block,&old)==0);
            assert(tcsetpgrp(0,owner)==0 && tcgetpgrp(0)==owner);
            assert(sigprocmask(SIG_SETMASK,&old,NULL)==0);
        }else{
            assert(kill(-job,SIGKILL)==0);
            assert(waitpid(job,&stopped,0)==job && WIFSIGNALED(stopped) && WTERMSIG(stopped)==SIGKILL);
        }
    }
    struct winsize w;
    if(ioctl(1,TIOCGWINSZ,&w)==0)assert(w.ws_row>0 && w.ws_col>0);
    assert(signal(SIGINT,jump_handler)!=SIG_ERR);
    int jumped=sigsetjmp(escape,1);
    if(!jumped){raise(SIGINT);assert(0);}
    assert(jumped==SIGINT);
    sigset_t mask;assert(sigprocmask(SIG_SETMASK,0,&mask)==0);
    assert(sigismember(&mask,SIGINT)==0);
    assert(signal(SIGINT,caught)!=SIG_ERR);
    assert(raise(SIGINT)==0 && seen==SIGINT);
    assert(signal(SIGINT,SIG_IGN)!=SIG_ERR);
    seen=0;assert(raise(SIGINT)==0 && seen==0);
    stack_t alt={alt_storage,0,sizeof alt_storage},off={0,SS_DISABLE,0};
    assert(sigaltstack(&alt,0)==0);
    struct sigaction sa={nested_handler,0,SA_ONSTACK};
    assert(sigaction(SIGUSR1,&sa,0)==0 && sigaction(SIGUSR2,&sa,0)==0);
    assert(raise(SIGUSR1)==0 && nested_seen==3);
    assert(sigaltstack(&off,0)==0);
    unsigned char *p=malloc(192*1024);assert(p);p[0]=17;
    mode_t parent_mask=umask(027);assert(parent_mask!=(mode_t)-1);
    pid_t child=fork();assert(child>=0);
    if(!child){
        assert(umask(077)==027);
        assert(umask(027)==077);
        p[0]=99;
        char *args[]={"/usr/bin/posix-process","--exec-child",0};
        char *env[]={"MIRAGE_EXEC=ok",0};
        environ=env;assert(setenv("PATH","/nonexistent:/usr/bin",1)==0);
        execvp("posix-process",args);perror("execvp");_exit(99);
    }
    int status=-1;assert(waitpid(child,&status,0)==child);
    assert(WIFEXITED(status)&&WEXITSTATUS(status)==23 && p[0]==17);
    assert(umask(parent_mask)==027);
    free(p);
    for(int variant=0;variant<3;variant++){
        child=fork();assert(child>=0);
        if(!child){
            if(variant==0){
                assert(setenv("MIRAGE_EXEC_LIST","ok",1)==0);
                assert(unsetenv("MIRAGE_EXEC_PARENT_ONLY")==0);
                execl("/usr/bin/posix-process","custom-argv0","--exec-list-child","tail",(char *)NULL);
            }else if(variant==1){
                assert(setenv("MIRAGE_EXEC_PARENT_ONLY","yes",1)==0);
                char *explicit_env[]={"MIRAGE_EXEC_LIST=ok",NULL};
                execle("/usr/bin/posix-process","custom-argv0","--exec-list-child","tail",(char *)NULL,explicit_env);
            }else{
                assert(setenv("MIRAGE_EXEC_LIST","ok",1)==0);
                assert(unsetenv("MIRAGE_EXEC_PARENT_ONLY")==0);
                assert(setenv("PATH","/nonexistent:/usr/bin",1)==0);
                execlp("posix-process","custom-argv0","--exec-list-child","tail",(char *)NULL);
            }
            perror("exec list");_exit(99);
        }
        assert(waitpid(child,&status,0)==child && WIFEXITED(status) && WEXITSTATUS(status)==24);
    }
    pthread_t unavailable;
    errno=0;assert(pthread_create(&unavailable,NULL,never_started,NULL)==EAGAIN && errno==0);
    sigset_t before,block,observed;
    assert(sigemptyset(&block)==0 && sigaddset(&block,SIGUSR1)==0);
    assert(pthread_sigmask(SIG_BLOCK,&block,&before)==0);
    assert(pthread_sigmask(SIG_SETMASK,NULL,&observed)==0 && sigismember(&observed,SIGUSR1)==1);
    assert(pthread_sigmask(SIG_SETMASK,&before,NULL)==0);
    errno=0;assert(pthread_sigmask(-1,&block,NULL)==EINVAL && errno==0);
    /* Exercise both a pending signal and a signal arriving while blocked.
       Returning from the handler must restore the original blocked mask. */
    struct sigaction suspend_action={caught,0,0},saved_suspend_action,saved_alarm_action;
    assert(sigaction(SIGUSR1,&suspend_action,&saved_suspend_action)==0);
    assert(sigaction(SIGALRM,&suspend_action,&saved_alarm_action)==0);
    assert(sigprocmask(SIG_BLOCK,&block,&before)==0);
    sigset_t temporary=before;assert(sigdelset(&temporary,SIGUSR1)==0);
    seen=0;assert(raise(SIGUSR1)==0 && seen==0);
    assert(sigsuspend(&temporary)==-1 && errno==EINTR && seen==SIGUSR1);
    assert(sigprocmask(SIG_SETMASK,0,&observed)==0 && sigismember(&observed,SIGUSR1)==1);
    assert(sigdelset(&temporary,SIGALRM)==0);
    seen=0;assert(alarm(1)==0);
    assert(sigsuspend(&temporary)==-1 && errno==EINTR && seen==SIGALRM);
    assert(sigprocmask(SIG_SETMASK,0,&observed)==0 && sigismember(&observed,SIGUSR1)==1);
    assert(sigprocmask(SIG_SETMASK,&before,0)==0);
    assert(sigaction(SIGUSR1,&saved_suspend_action,0)==0);
    assert(sigaction(SIGALRM,&saved_alarm_action,0)==0);
    struct sigaction child_action={child_notice,0,SA_NOCLDSTOP},old_child_action;
    assert(sigaction(SIGCHLD,&child_action,&old_child_action)==0);
    int gate[2];assert(pipe(gate)==0);
    child=fork();assert(child>=0);
    if(!child){char token;close(gate[1]);raise(SIGSTOP);assert(read(gate[0],&token,1)==1&&token=='x');close(gate[0]);_exit(41);}
    assert(close(gate[0])==0);
    assert(waitpid(child,&status,WUNTRACED)==child);
    assert(WIFSTOPPED(status)&&WSTOPSIG(status)==SIGSTOP);
    assert(waitpid(child,&status,WUNTRACED|WNOHANG)==0);
    assert(kill(child,SIGCONT)==0);
    assert(waitpid(child,&status,WCONTINUED)==child&&WIFCONTINUED(status));
    assert(waitpid(child,&status,WCONTINUED|WNOHANG)==0);
    assert(child_notices==0);
    assert(write(gate[1],"x",1)==1&&close(gate[1])==0);
    assert(waitpid(child,&status,0)==child && WIFEXITED(status)&&WEXITSTATUS(status)==41);
    assert(child_notices==1);
    assert(sigaction(SIGCHLD,&old_child_action,NULL)==0);
    int pp[2];assert(pipe2(pp,O_NONBLOCK)==0);
    int other=dup(pp[0]);assert(other>=0);
    assert(fcntl(other,F_GETFL)&O_NONBLOCK);
    char b;
    assert(read(pp[0],&b,1)==-1&&errno==EAGAIN);
    assert(fcntl(other,F_SETFL,0)==0 && !(fcntl(pp[0],F_GETFL)&O_NONBLOCK));
    assert(close(other)==0 && close(pp[0])==0);
    assert(signal(SIGPIPE,SIG_IGN)!=SIG_ERR);
    assert(write(pp[1],"x",1)==-1 && errno==EPIPE);
    assert(close(pp[1])==0);
    assert(waitpid(child,&status,WNOHANG)==-1 && errno==ECHILD);
    /* A native blocking wait must survive a child sleeping in the kernel.
       Do not rely on a userspace WNOHANG/yield loop. */
    child=fork();assert(child>=0);
    if(!child){struct timespec delay={0,100000000};assert(nanosleep(&delay,0)==0);_exit(37);}
    assert(waitpid(child,&status,WNOHANG)==0);
    assert(wait4(child,&status,0,0)==child && WIFEXITED(status)&&WEXITSTATUS(status)==37);
    /* A child with no syscalls after the handshake can only yield execution
       through hardware preemption; enforce an external VM watchdog. */
    int ready[2];assert(pipe(ready)==0);child=fork();assert(child>=0);
    if(!child){close(ready[0]);assert(write(ready[1],"r",1)==1);for(;;)__asm__ volatile("pause" ::: "memory");}
    close(ready[1]);assert(read(ready[0],&b,1)==1 && b=='r');close(ready[0]);
    assert(kill(child,SIGKILL)==0 && waitpid(child,&status,0)==child && WIFSIGNALED(status)&&WTERMSIG(status)==SIGKILL);
    puts("Mirage POSIX process smoke passed");return 0;
}
