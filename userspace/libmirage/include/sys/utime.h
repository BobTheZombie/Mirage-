#ifndef _MIRAGE_SYS_UTIME_H
#define _MIRAGE_SYS_UTIME_H
#include <sys/types.h>
#include <features.h>
__BEGIN_DECLS
struct utimbuf { time_t actime, modtime; };
/* Timestamp mutation is unavailable in the current kernel (ENOSYS). */
int utime(const char *,const struct utimbuf *);
__END_DECLS
#endif
