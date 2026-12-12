#ifndef _MIRAGE_SYS_TIMES_H
#define _MIRAGE_SYS_TIMES_H
#include <sys/types.h>
#include <features.h>
__BEGIN_DECLS
struct tms { clock_t tms_utime,tms_stime,tms_cutime,tms_cstime; };
clock_t times(struct tms *);
__END_DECLS
#endif
