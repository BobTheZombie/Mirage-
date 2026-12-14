#ifndef _MIRAGE_FNMATCH_H
#define _MIRAGE_FNMATCH_H
#include <features.h>
__BEGIN_DECLS
#define FNM_PATHNAME 1
#define FNM_NOESCAPE 2
#define FNM_PERIOD 4
#define FNM_LEADING_DIR 8
#define FNM_CASEFOLD 16
#define FNM_FILE_NAME FNM_PATHNAME
#define FNM_NOMATCH 1
int fnmatch(const char *, const char *, int);
__END_DECLS
#endif
