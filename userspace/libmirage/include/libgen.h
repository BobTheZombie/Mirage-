#ifndef _MIRAGE_LIBGEN_H
#define _MIRAGE_LIBGEN_H
#include <features.h>
__BEGIN_DECLS
/* POSIX pathname components. The functions may modify the input buffer;
 * NULL and empty paths return ".". No filesystem lookup is performed. */
char *basename(char *);
char *dirname(char *);
__END_DECLS
#endif
