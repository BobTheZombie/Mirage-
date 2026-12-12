/* Narrow C-locale port adapter for GNU Hello 2.10 and Coreutils 8.32 true/false. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <getopt.h>
#include <errno.h>
#include <stdbool.h>
#include <ctype.h>
#include <assert.h>
#include <unistd.h>
#define ENABLE_NLS 0
#define _(s) (s)
#define N_(s) (s)
#define STREQ(a,b) (strcmp((a),(b))==0)
#define LC_ALL 0
#define setlocale(c,s) ((void)(c),(void)(s))
#define bindtextdomain(a,b) ((void)(a),(void)(b))
#define textdomain(a) ((void)(a))
#define LOCALEDIR "/usr/share/locale"
#define initialize_main(a,b) ((void)(a),(void)(b))
static const char *program_name;
static inline void set_program_name(const char *s) { program_name=s?s:""; }
#ifdef MIRAGE_GNU_HELLO
#define PACKAGE "hello"
#define PACKAGE_NAME "GNU Hello"
#define VERSION "2.10"
#define COPYRIGHT_YEAR 2014
#define PACKAGE_BUGREPORT "bug-hello@gnu.org"
#define PACKAGE_URL "https://www.gnu.org/software/hello/"
static inline void error(int status,int err,const char *fmt,...) {
    va_list a; va_start(a,fmt); fprintf(stderr,"%s: ",program_name);
    vfprintf(stderr,fmt,a);va_end(a);
    if(err)fprintf(stderr,": %s",strerror(err));
    fputc('\n',stderr);if(status)exit(status);
}
#else
#define PACKAGE "coreutils"
#define PACKAGE_NAME "GNU coreutils"
#define Version "8.32"
#define proper_name(s) (s)
#define HELP_OPTION_DESCRIPTION "      --help     display this help and exit\n"
#define VERSION_OPTION_DESCRIPTION "      --version  output version information and exit\n"
#define USAGE_BUILTIN_WARNING "%s: shell built-in may differ\n"
static inline void emit_ancillary_info(const char *name) { (void)name; }
static inline void version_etc(FILE *f,const char *name,const char *package,const char *version,...) {
    fprintf(f,"%s (%s) %s\n",name,package,version);
}
#endif

#ifdef MIRAGE_GNU_COREUTILS
#define FALLTHROUGH __attribute__((fallthrough))
#define GETOPT_HELP_OPTION_DECL "help", no_argument, NULL, 256
#define GETOPT_VERSION_OPTION_DECL "version", no_argument, NULL, 257
#define case_GETOPT_HELP_CHAR case 256: usage(EXIT_SUCCESS); break
#define case_GETOPT_VERSION_CHAR(name,...) case 257: version_etc(stdout,name,PACKAGE_NAME,Version,__VA_ARGS__); return EXIT_SUCCESS
#define initialize_exit_failure(n) ((void)(n))
#define IS_RELATIVE_FILE_NAME(s) (*(s)!='/')
#define FILE_SYSTEM_PREFIX_LEN(s) (0)
static inline void emit_try_help(void) { fprintf(stderr,"Try '%s --help' for more information.\n",program_name); }
static inline void emit_mandatory_arg_note(void) { fputs("Mandatory arguments to long options are mandatory for short options too.\n",stdout); }
static inline const char *quote(const char *s) { return s; }
static inline void error(int status,int err,const char *fmt,...) {
    va_list a; va_start(a,fmt); fprintf(stderr,"%s: ",program_name);
    vfprintf(stderr,fmt,a); va_end(a);
    if(err) fprintf(stderr,": %s",strerror(err));
    fputc('\n',stderr); if(status)exit(status);
}
/* POSIX slash-only pathname helpers; no drive prefixes or special // root. */
static inline size_t dir_len(const char *s) {
    size_t n=strlen(s);
    while(n>0 && s[n-1]=='/') --n;
    if(!n) return *s=='/' ? 1 : 0;
    while(n>0 && s[n-1]!='/') --n;
    while(n>1 && s[n-1]=='/') --n;
    return n;
}
static inline char *base_name(const char *s) {
    size_t n=strlen(s), start;
    while(n>0 && s[n-1]=='/') --n;
    if(!n && *s=='/') return strdup("/");
    start=n; while(start && s[start-1]!='/') --start;
    char *p=malloc(n-start+1);
    if(!p)error(EXIT_FAILURE,errno,"memory exhausted");
    memcpy(p,s+start,n-start);p[n-start]=0;return p;
}
static inline bool strip_trailing_slashes(char *s) {
    size_t n=strlen(s), old=n; while(n>1 && s[n-1]=='/') --n; s[n]=0; return n!=old;
}
#endif
