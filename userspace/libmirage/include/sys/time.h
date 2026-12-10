#ifndef _MIRAGE_SYS_TIME_H
#define _MIRAGE_SYS_TIME_H
#include <sys/types.h>
#include <time.h>
#include <features.h>
__BEGIN_DECLS
typedef long suseconds_t;
struct timeval { time_t tv_sec; suseconds_t tv_usec; };
/* Second argument must be NULL; realtime requires a validated RTC. */
int gettimeofday(struct timeval *,void *);
__END_DECLS
#endif
