#include <glob.h>
#include <fnmatch.h>
#include <stdio.h>
#include <string.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <unistd.h>

#define CHECK(x) do { if(!(x)){printf("glob-smoke failed line %d\n",__LINE__);return 1;} } while(0)
int main(void){
    CHECK(!fnmatch("a*[0-9]","abc9",0));
    CHECK(fnmatch("*",".hidden",FNM_PERIOD)==FNM_NOMATCH);
    CHECK(fnmatch("*","a/b",FNM_PATHNAME)==FNM_NOMATCH);
    CHECK(!fnmatch("[[:digit:]]","5",0));
    CHECK(!fnmatch("a\\*","a*",0));
    CHECK(!fnmatch("A?","ab",FNM_CASEFOLD));
    char dir[]="/tmp/glob-smoke-XXXXXX";
    CHECK(mkdtemp(dir)!=0);
    CHECK(chdir(dir)==0);
    FILE *f=fopen("b.txt","w");CHECK(f!=0);CHECK(!fclose(f));
    f=fopen("a.txt","w");CHECK(f!=0);CHECK(!fclose(f));
    f=fopen(".hidden.txt","w");CHECK(f!=0);CHECK(!fclose(f));
    CHECK(!mkdir("sub",0700));
    glob_t g={0};g.gl_offs=1;
    CHECK(!glob("*.txt",GLOB_DOOFFS,0,&g));
    CHECK(g.gl_pathc==2&&g.gl_pathv[0]==0&&g.gl_pathv[3]==0);
    CHECK(!strcmp(g.gl_pathv[1],"a.txt")&&!strcmp(g.gl_pathv[2],"b.txt"));
    CHECK(!glob("sub",GLOB_DOOFFS|GLOB_APPEND|GLOB_MARK,0,&g));
    CHECK(g.gl_pathc==3&&!strcmp(g.gl_pathv[3],"sub/"));
    globfree(&g);
    CHECK(glob("absent*",0,0,&g)==GLOB_NOMATCH);
    globfree(&g);
    CHECK(!glob("absent*",GLOB_NOCHECK,0,&g));
    CHECK(g.gl_pathc==1&&!strcmp(g.gl_pathv[0],"absent*"));
    globfree(&g);
    CHECK(!unlink("a.txt")&&!unlink("b.txt")&&!unlink(".hidden.txt"));
    CHECK(!rmdir("sub")&&!chdir("/")&&!rmdir(dir));
    puts("native glob/fnmatch smoke PASS");return 0;
}
