#ifndef _MIRAGE_WCHAR_H
#define _MIRAGE_WCHAR_H
#include <stddef.h>
#include <features.h>
typedef __WINT_TYPE__ wint_t;
/* Packed UTF-8 accumulator and continuation state; zero is initial. */
typedef struct { unsigned int state; } mbstate_t;
#define WEOF ((wint_t)-1)
#ifndef WCHAR_MIN
#define WCHAR_MIN __WCHAR_MIN__
#endif
#ifndef WCHAR_MAX
#define WCHAR_MAX __WCHAR_MAX__
#endif
__BEGIN_DECLS
size_t mbrtowc(wchar_t *,const char *,size_t,mbstate_t *);
size_t mbrlen(const char *,size_t,mbstate_t *);
size_t wcrtomb(char *,wchar_t,mbstate_t *);
int mbsinit(const mbstate_t *);
size_t mbsrtowcs(wchar_t *,const char **,size_t,mbstate_t *);
size_t wcsrtombs(char *,const wchar_t **,size_t,mbstate_t *);
int wcwidth(wchar_t);
int wcswidth(const wchar_t *,size_t);
/* String operations count wchar_t elements, never encoded UTF-8 bytes. */
size_t wcslen(const wchar_t *);
size_t wcsnlen(const wchar_t *,size_t);
wchar_t *wcscpy(wchar_t *,const wchar_t *);
wchar_t *wcsncpy(wchar_t *,const wchar_t *,size_t);
wchar_t *wcpcpy(wchar_t *,const wchar_t *);
wchar_t *wcpncpy(wchar_t *,const wchar_t *,size_t);
wchar_t *wcscat(wchar_t *,const wchar_t *);
wchar_t *wcsncat(wchar_t *,const wchar_t *,size_t);
int wcscmp(const wchar_t *,const wchar_t *);
int wcscoll(const wchar_t *,const wchar_t *);
size_t wcsxfrm(wchar_t *,const wchar_t *,size_t);
int wcsncmp(const wchar_t *,const wchar_t *,size_t);
int wcscasecmp(const wchar_t *,const wchar_t *);
int wcsncasecmp(const wchar_t *,const wchar_t *,size_t);
wchar_t *wcschr(const wchar_t *,wchar_t);
wchar_t *wcsrchr(const wchar_t *,wchar_t);
wchar_t *wcschrnul(const wchar_t *,wchar_t);
wchar_t *wcsstr(const wchar_t *,const wchar_t *);
wchar_t *wcspbrk(const wchar_t *,const wchar_t *);
size_t wcsspn(const wchar_t *,const wchar_t *);
size_t wcscspn(const wchar_t *,const wchar_t *);
wchar_t *wcstok(wchar_t *,const wchar_t *,wchar_t **);
wchar_t *wcsdup(const wchar_t *);
wchar_t *wmemcpy(wchar_t *,const wchar_t *,size_t);
wchar_t *wmempcpy(wchar_t *,const wchar_t *,size_t);
wchar_t *wmemmove(wchar_t *,const wchar_t *,size_t);
wchar_t *wmemset(wchar_t *,wchar_t,size_t);
int wmemcmp(const wchar_t *,const wchar_t *,size_t);
wchar_t *wmemchr(const wchar_t *,wchar_t,size_t);
wint_t btowc(int);
int wctob(wint_t);
__END_DECLS
#endif /* _MIRAGE_WCHAR_H */
