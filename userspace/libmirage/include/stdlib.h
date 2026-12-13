#ifndef _MIRAGE_STDLIB_H
#define _MIRAGE_STDLIB_H
#include <stddef.h>
#include <stdint.h>
#include <features.h>
__BEGIN_DECLS
#define EXIT_SUCCESS 0
#define EXIT_FAILURE 1
/* setlocale supports only C/POSIX, both single-byte locales.
 * Keep this consistent with MB_LEN_MAX in limits.h. */
#define MB_CUR_MAX ((size_t)1)
int wctomb(char *,wchar_t);
int mbtowc(wchar_t *,const char *,size_t);
int mblen(const char *,size_t);
size_t mbstowcs(wchar_t *,const char *,size_t);
size_t wcstombs(char *,const wchar_t *,size_t);
void *malloc(size_t);
void *calloc(size_t,size_t);
void *realloc(void *,size_t);
void *reallocarray(void *,size_t,size_t);
void free(void *);
void *aligned_alloc(size_t,size_t);
int posix_memalign(void **,size_t,size_t);
/* BSD-style program name access, initialized before main. */
const char *getprogname(void);
void setprogname(const char *);
char *realpath(const char *,char *);
char *canonicalize_file_name(const char *);
char *getenv(const char *);
int setenv(const char *,const char *,int);
int unsetenv(const char *);
int putenv(char *);
int atexit(void (*)(void));
void qsort(void *,size_t,size_t,int (*)(const void *,const void *));
void *bsearch(const void *,const void *,size_t,size_t,int (*)(const void *,const void *));
typedef struct { int quot,rem; } div_t;
typedef struct { long quot,rem; } ldiv_t;
typedef struct { long long quot,rem; } lldiv_t;
div_t div(int,int);
ldiv_t ldiv(long,long);
lldiv_t lldiv(long long,long long);
long long llabs(long long);
long long atoll(const char *);
int system(const char *);
void _Exit(int) __MIRAGE_NORETURN;
long strtol(const char *,char **,int);
unsigned long strtoul(const char *,char **,int);
long long strtoll(const char *,char **,int);
unsigned long long strtoull(const char *,char **,int);
float strtof(const char *,char **);
double strtod(const char *,char **);
long double strtold(const char *,char **);
double atof(const char *);
int atoi(const char *);
long atol(const char *);
/* Deterministic non-cryptographic C PRNG. */
#define RAND_MAX 2147483647
int rand(void);
void srand(unsigned int);
int mkstemp(char *);
char *mkdtemp(char *);
int abs(int);
long labs(long);
void exit(int) __MIRAGE_NORETURN;
void abort(void) __MIRAGE_NORETURN;
__END_DECLS
#endif /* _MIRAGE_STDLIB_H */
