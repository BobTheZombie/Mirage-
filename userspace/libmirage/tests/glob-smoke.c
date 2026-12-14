#include <glob.h>
#include <libgen.h>
#include <sys/resource.h>
#include <fnmatch.h>
#include <stdio.h>
#include <string.h>
#include <strings.h>
#include <locale.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <unistd.h>

#define CHECK(x) do { if(!(x)){printf("glob-smoke failed line %d\n",__LINE__);return 1;} } while(0)
int main(void){
    /* The supported C and UTF-8 locales use ASCII byte case folding.
       Test ordering, prefixes, high bytes and the bounded variant. */
    const char *locales[]={"C","C.UTF-8","en_US.UTF-8"};
    for(size_t i=0;i<sizeof locales/sizeof locales[0];++i){
        CHECK(setlocale(LC_ALL,locales[i])!=0);
        CHECK(!strcasecmp("Alpha","aLPHA"));
        CHECK(strcasecmp("abc","ABD")<0);
        CHECK(strcasecmp("abcd","ABC")>0);
        CHECK(!strncasecmp("abcX","ABCy",3));
        CHECK(strncasecmp("abcX","ABCy",4)<0);
        CHECK(!strncasecmp("a","b",0));
        CHECK(strcasecmp("\xc3\x89","\xc3\xa9")<0);
    }
    CHECK(setlocale(LC_ALL,"C")!=0);
    static const struct { const char *path, *base, *dir; } cases[] = {
        {"", ".", "."}, {"/", "/", "/"}, {"////", "/", "/"},
        {"foo", "foo", "."}, {"foo///", "foo", "."},
        {"/foo", "foo", "/"}, {"foo//bar///", "bar", "foo"},
        {"/usr/bin/xz", "xz", "/usr/bin"}, {"..", "..", "."},
        {"//foo", "foo", "/"}
    };
    for (size_t i=0; i<sizeof cases/sizeof cases[0]; ++i) {
        char a[64], b[64];
        strcpy(a,cases[i].path); strcpy(b,cases[i].path);
        CHECK(!strcmp(basename(a),cases[i].base));
        CHECK(!strcmp(dirname(b),cases[i].dir));
    }
    CHECK(!strcmp(basename(NULL),"."));
    CHECK(!strcmp(dirname(NULL),"."));
    CHECK(RLIM_SAVED_CUR==RLIM_INFINITY && RLIM_SAVED_MAX==RLIM_INFINITY);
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
