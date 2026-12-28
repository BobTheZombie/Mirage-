#ifndef _MIRAGE_TIME_H
#define _MIRAGE_TIME_H
#include <stddef.h>
#include <mirage/time-types.h>
#include <features.h>
__BEGIN_DECLS
struct timespec { time_t tv_sec; long tv_nsec; };
#define CLOCKS_PER_SEC 1000000L
clock_t clock(void);
#define CLOCK_REALTIME 0
#define CLOCK_MONOTONIC 1
int clock_getres(clockid_t, struct timespec *);
int clock_gettime(clockid_t, struct timespec *);
int nanosleep(const struct timespec *,struct timespec *);
struct tm {
    int tm_sec,tm_min,tm_hour,tm_mday,tm_mon,tm_year;
    int tm_wday,tm_yday,tm_isdst;
    long tm_gmtoff;
    const char *tm_zone;
};
time_t time(time_t *);
double difftime(time_t,time_t);
struct tm *gmtime(const time_t *);
struct tm *gmtime_r(const time_t *,struct tm *);
struct tm *localtime(const time_t *);
struct tm *localtime_r(const time_t *,struct tm *);
char *asctime(const struct tm *);
char *asctime_r(const struct tm *,char *);
char *ctime(const time_t *);
char *ctime_r(const time_t *,char *);
time_t mktime(struct tm *);
time_t timegm(struct tm *);
size_t strftime(char *,size_t,const char *,const struct tm *);
void tzset(void);
extern char *tzname[2];
extern long timezone;
extern int daylight;
__END_DECLS
#endif /* _MIRAGE_TIME_H */
