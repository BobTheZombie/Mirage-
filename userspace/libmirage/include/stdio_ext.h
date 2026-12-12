#ifndef _MIRAGE_STDIO_EXT_H
#define _MIRAGE_STDIO_EXT_H
#include <stdio.h>
#include <features.h>
__BEGIN_DECLS
int __freading(FILE *);
int __fwriting(FILE *);
int __freadable(FILE *);
int __fwritable(FILE *);
size_t __fpending(FILE *);
size_t __fbufsize(FILE *);
int __flbf(FILE *);
size_t __freadahead(FILE *);
const char *__freadptr(FILE *,size_t *);
void __freadptrinc(FILE *,size_t);
void __fseterr(FILE *);
void __fpurge(FILE *);
int fpurge(FILE *);
__END_DECLS
#endif
