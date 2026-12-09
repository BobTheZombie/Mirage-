#ifndef _MIRAGE_INTTYPES_H
#define _MIRAGE_INTTYPES_H
#include <stdint.h>
#include <features.h>
__BEGIN_DECLS
intmax_t strtoimax(const char *,char **,int);
uintmax_t strtoumax(const char *,char **,int);
__END_DECLS
#define PRId8 "d"
#define PRIu8 "u"
#define PRIx8 "x"
#define PRId16 "d"
#define PRIu16 "u"
#define PRIx16 "x"
#define PRId32 "d"
#define PRIu32 "u"
#define PRIx32 "x"
#define PRId64 "ld"
#define PRIu64 "lu"
#define PRIx64 "lx"
#define PRIdMAX "ld"
#define PRIuMAX "lu"
#define PRIxMAX "lx"
#define PRIdPTR "ld"
#define PRIuPTR "lu"
#define PRIxPTR "lx"
#endif /* _MIRAGE_INTTYPES_H */
