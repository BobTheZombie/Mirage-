/* Narrow C-locale port adapter for GNU Hello 2.10 and Coreutils 8.32 true/false. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <getopt.h>
#include <errno.h>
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
