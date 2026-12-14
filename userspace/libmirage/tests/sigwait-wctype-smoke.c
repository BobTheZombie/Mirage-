#include <signal.h>
#include <wctype.h>
#include <errno.h>
#include <stdio.h>
#include <unistd.h>
#include <sys/wait.h>
#define CHECK(x) do { if(!(x)){printf("sigwait-wctype-smoke failed line %d\n",__LINE__);return 1;} } while(0)
int main(void){
    CHECK(wctype("digit")!=0);
    CHECK(iswctype(L'7',wctype("digit")));
    CHECK(!iswctype(L'a',wctype("digit")));
    CHECK(!iswctype(WEOF,wctype("alpha")));
    CHECK(!wctype("unknown-class"));
    CHECK(towctrans(L'a',wctrans("toupper"))==L'A');
    sigset_t mask,old;
    CHECK(!sigemptyset(&mask)&&!sigaddset(&mask,SIGUSR1));
    CHECK(!sigprocmask(SIG_BLOCK,&mask,&old));
    CHECK(!raise(SIGUSR1));
    int sig=0;
    errno=EDOM;
    CHECK(!sigwait(&mask,&sig)&&sig==SIGUSR1&&errno==EDOM);
    pid_t child=fork();
    CHECK(child>=0);
    if(child==0){
        sleep(1);
        _exit(kill(getppid(),SIGUSR1)?1:0);
    }
    CHECK(!sigwait(&mask,&sig)&&sig==SIGUSR1);
    int status=0;
    CHECK(waitpid(child,&status,0)==child&&WIFEXITED(status)&&WEXITSTATUS(status)==0);
    CHECK(!sigprocmask(SIG_SETMASK,&old,0));
    /* SIGBUS is a native signal number, not a SIGSEGV alias. Test
       explicit delivery independently of hardware fault translation. */
    CHECK(SIGBUS==7 && SIGBUS!=SIGSEGV);
    CHECK(!sigemptyset(&mask)&&!sigaddset(&mask,SIGBUS));
    CHECK(!sigprocmask(SIG_BLOCK,&mask,&old));
    CHECK(!raise(SIGBUS));
    CHECK(!sigwait(&mask,&sig)&&sig==SIGBUS);
    CHECK(!sigprocmask(SIG_SETMASK,&old,0));
    child=fork();
    CHECK(child>=0);
    if(child==0){
        CHECK(signal(SIGBUS,SIG_DFL)!=SIG_ERR);
        raise(SIGBUS);
        _exit(99);
    }
    CHECK(waitpid(child,&status,0)==child&&WIFSIGNALED(status)&&WTERMSIG(status)==SIGBUS);
    puts("native sigwait and wctype smoke PASS");
    return 0;
}
