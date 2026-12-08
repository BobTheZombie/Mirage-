#ifndef _MIRAGE_SYS_PARAM_H
#define _MIRAGE_SYS_PARAM_H
#include <limits.h>
#define MAXPATHLEN PATH_MAX
#define MAXNAMLEN NAME_MAX
#ifndef MIN
#define MIN(a,b) ((a)<(b)?(a):(b))
#endif
#ifndef MAX
#define MAX(a,b) ((a)>(b)?(a):(b))
#endif
#endif
