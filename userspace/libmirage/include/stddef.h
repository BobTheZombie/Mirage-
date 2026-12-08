#ifndef _MIRAGE_STDDEF_H
#define _MIRAGE_STDDEF_H
typedef __SIZE_TYPE__ size_t;
typedef __PTRDIFF_TYPE__ ptrdiff_t;
#ifndef __cplusplus
typedef __WCHAR_TYPE__ wchar_t;
#define NULL ((void *)0)
#else
#define NULL 0
#endif
typedef struct { long long __ll; long double __ld; } max_align_t;
#define offsetof(t,m) __builtin_offsetof(t,m)
#endif /* _MIRAGE_STDDEF_H */
