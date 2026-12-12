#ifndef _MIRAGE_TIME_TYPES_H
#define _MIRAGE_TIME_TYPES_H
/* Leaf ABI types: do not include public headers here. Gnulib may enter
 * time.h from stdint.h while sys/types.h is still being expanded. */
#if !defined(__x86_64__) || __SIZEOF_POINTER__ != 8 || __SIZEOF_LONG__ != 8
#error "Mirage C sysroot currently supports x86_64 LP64 only"
#endif
typedef long time_t;
typedef int clockid_t;
typedef long clock_t;
#endif /* _MIRAGE_TIME_TYPES_H */
