#ifndef _MIRAGE_STDLIB_H
#define _MIRAGE_STDLIB_H
#include <stddef.h>
#include <stdint.h>
#include <features.h>
__BEGIN_DECLS
#define EXIT_SUCCESS 0
#define EXIT_FAILURE 1
void *malloc(size_t);
void *calloc(size_t,size_t);
void *realloc(void *,size_t);
void *reallocarray(void *,size_t,size_t);
void free(void *);
void *aligned_alloc(size_t,size_t);
int posix_memalign(void **,size_t,size_t);
char *getenv(const char *);
int setenv(const char *,const char *,int);
int unsetenv(const char *);
int atexit(void (*)(void));
void qsort(void *,size_t,size_t,int (*)(const void *,const void *));
long strtol(const char *,char **,int);
unsigned long strtoul(const char *,char **,int);
int atoi(const char *);
long atol(const char *);
int abs(int);
long labs(long);
void exit(int) __MIRAGE_NORETURN;
void abort(void) __MIRAGE_NORETURN;
__END_DECLS
#endif /* _MIRAGE_STDLIB_H */
