#ifndef _MIRAGE_FEATURES_H
#define _MIRAGE_FEATURES_H
/* Mirage source compatibility, not a claim of glibc ABI compatibility. */
#define __MIRAGE__ 1
#define __MIRAGE_LIBC__ 1
#define __MIRAGE_LIBC_MINOR__ 0
#ifdef _GNU_SOURCE
#ifndef _DEFAULT_SOURCE
#define _DEFAULT_SOURCE 1
#endif
#endif
#ifdef __cplusplus
#define __BEGIN_DECLS extern "C" {
#define __END_DECLS }
#else
#define __BEGIN_DECLS
#define __END_DECLS
#endif
#define __MIRAGE_NORETURN __attribute__((__noreturn__))
#define __MIRAGE_PRINTF(a,b) __attribute__((__format__(__printf__,a,b)))
#endif /* _MIRAGE_FEATURES_H */
