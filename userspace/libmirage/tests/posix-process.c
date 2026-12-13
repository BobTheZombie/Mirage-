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
    if(argc==3 && !strcmp(argv[1],"--exec-long-child")){
        assert(strlen(argv[2])==5000);
        for(size_t i=0;i<5000;i++)assert(argv[2][i]==(char)('a'+i%26));
        const char *value=getenv("MIRAGE_LONG");
        assert(value && strlen(value)==5000 && !strcmp(value,argv[2]));
        return 25;
    }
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
    assert(tcsetattr(0,TCSANOW,&saved)==0);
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
    int status=-1;
    struct rusage usage;
    memset(&usage,0xff,sizeof usage);
    assert(wait4(child,&status,0,&usage)==child);
    assert(usage.ru_utime.tv_sec>=0 && usage.ru_utime.tv_usec>=0 &&
           usage.ru_utime.tv_usec<1000000);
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
    /* GCC passes long COLLECT_GCC_OPTIONS / COMPILER_PATH strings to
       collect2. Exercise both argv and envp across page boundaries. */
    char *long_data=mmap(NULL, 8192, PROT_READ|PROT_WRITE,
                         MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    assert(long_data!=MAP_FAILED);
    char *long_arg=long_data+3000;
    for(size_t i=0;i<5000;i++)long_arg[i]=(char)('a'+i%26);
    long_arg[5000]=0;
    char *long_env=malloc(5013);assert(long_env);
    strcpy(long_env,"MIRAGE_LONG=");strcat(long_env,long_arg);
    child=fork();assert(child>=0);
    if(!child){
        char *args[]={"/usr/bin/posix-process","--exec-long-child",long_arg,NULL};
        char *env[]={long_env,NULL};
        execve(args[0],args,env);perror("exec long strings");_exit(99);
    }
    assert(waitpid(child,&status,0)==child && WIFEXITED(status) && WEXITSTATUS(status)==25);
    assert(munmap(long_data,8192)==0);free(long_env);
    /* Reject a string exceeding the independent exec string cap. */
    char *too_long=malloc(16385);assert(too_long);
    memset(too_long,'x',16384);too_long[16384]=0;
    char *bad_args[]={"/usr/bin/posix-process",too_long,NULL};
    errno=0;
    assert(execve(bad_args[0],bad_args,environ)==-1 && errno==EINVAL);
    free(too_long);
    /* Realpath must examine each component before interpreting dot-dot. */
    char *canonical=realpath("/usr//bin/../bin/true",NULL);
    assert(canonical && !strcmp(canonical,"/usr/bin/true"));free(canonical);
    errno=0;assert(!realpath("/usr/bin/true/..",NULL)&&errno==ENOTDIR);
    errno=0;assert(!realpath("",NULL)&&errno==ENOENT);
    char rpath[129];
    assert(realpath("/usr/./bin/true",rpath)==rpath&&!strcmp(rpath,"/usr/bin/true"));
    /* A writable native root supports symlinks; recovery Ext4 may not. */
    if(symlink("/usr/bin/true","/tmp/realpath-test-link")==0){
        canonical=canonicalize_file_name("/tmp/realpath-test-link");
        assert(canonical&&!strcmp(canonical,"/usr/bin/true"));free(canonical);
        assert(unlink("/tmp/realpath-test-link")==0);
        assert(symlink("realpath-test-loop","/tmp/realpath-test-loop")==0);
        errno=0;assert(!realpath("/tmp/realpath-test-loop",NULL)&&errno==ELOOP);
        assert(unlink("/tmp/realpath-test-loop")==0);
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
