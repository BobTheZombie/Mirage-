#ifndef _MIRAGE_STDIO_H
#define _MIRAGE_STDIO_H
#include <stddef.h>
#include <sys/types.h>
#include <stdarg.h>
#include <features.h>
__BEGIN_DECLS
typedef struct __mirage_FILE FILE;
/* Legacy GNU libraries detect a declared FILE through this macro. */
#ifndef _STDIO_H
#define _STDIO_H 1
#endif
/* Only the single-byte C locale is supported. */
typedef off_t fpos_t;
extern FILE *stdin, *stdout, *stderr;
#define EOF (-1)
#define BUFSIZ 1024
#define _IOFBF 0
#define _IOLBF 1
#define _IONBF 2
int setvbuf(FILE *,char *,int,size_t);
void setbuf(FILE *,char *);
#define SEEK_SET 0
#define SEEK_CUR 1
#define SEEK_END 2
FILE *fopen(const char *,const char *);
FILE *freopen(const char *,const char *,FILE *);
FILE *fdopen(int,const char *);
int fclose(FILE *);
int fflush(FILE *);
int fileno(FILE *);
int feof(FILE *);
int ferror(FILE *);
void clearerr(FILE *);
size_t fread(void *,size_t,size_t,FILE *);
size_t fwrite(const void *,size_t,size_t,FILE *);
int fgetc(FILE *);
int getc(FILE *);
int ungetc(int,FILE *);
int fputc(int,FILE *);
int putc(int,FILE *);
int getchar(void);
int putchar(int);
char *fgets(char *,int,FILE *);
ssize_t getline(char **,size_t *,FILE *);
ssize_t getdelim(char **,size_t *,int,FILE *);
int fputs(const char *,FILE *);
int puts(const char *);
int fseek(FILE *,long,int);
long ftell(FILE *);
int fgetpos(FILE *,fpos_t *);
int fsetpos(FILE *,const fpos_t *);
FILE *tmpfile(void);
int fseeko(FILE *,off_t,int);
off_t ftello(FILE *);
#define fseeko64 fseeko
#define ftello64 ftello
void rewind(FILE *);
int rename(const char *,const char *);
int renameat(int,const char *,int,const char *);
int remove(const char *);
void perror(const char *);
int printf(const char *,...) __MIRAGE_PRINTF(1,2);
int fprintf(FILE *,const char *,...) __MIRAGE_PRINTF(2,3);
int sprintf(char *,const char *,...) __MIRAGE_PRINTF(2,3);
int vsprintf(char *,const char *,va_list) __MIRAGE_PRINTF(2,0);
int snprintf(char *,size_t,const char *,...) __MIRAGE_PRINTF(3,4);
int vprintf(const char *,va_list) __MIRAGE_PRINTF(1,0);
int vfprintf(FILE *,const char *,va_list) __MIRAGE_PRINTF(2,0);
int vsnprintf(char *,size_t,const char *,va_list) __MIRAGE_PRINTF(3,0);
int vasprintf(char **,const char *,va_list) __MIRAGE_PRINTF(2,0);
int asprintf(char **,const char *,...) __MIRAGE_PRINTF(2,3);
int scanf(const char *,...) __attribute__((__format__(__scanf__,1,2)));
int fscanf(FILE *,const char *,...) __attribute__((__format__(__scanf__,2,3)));
int sscanf(const char *,const char *,...) __attribute__((__format__(__scanf__,2,3)));
int vscanf(const char *,va_list) __attribute__((__format__(__scanf__,1,0)));
int vfscanf(FILE *,const char *,va_list) __attribute__((__format__(__scanf__,2,0)));
int vsscanf(const char *,const char *,va_list) __attribute__((__format__(__scanf__,2,0)));
#define getc fgetc
#define putc fputc
#define fopen64 fopen
#define freopen64 freopen
__END_DECLS
#endif /* _MIRAGE_STDIO_H */
