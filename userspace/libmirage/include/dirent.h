#ifndef _MIRAGE_DIRENT_H
#define _MIRAGE_DIRENT_H
#include <sys/types.h>
#include <limits.h>
#include <features.h>
__BEGIN_DECLS
struct dirent { ino_t d_ino; off_t d_off; unsigned short d_reclen; unsigned char d_type; char d_name[NAME_MAX+1]; };
#define DT_UNKNOWN 0
#define DT_FIFO 1
#define DT_CHR 2
#define DT_DIR 4
#define DT_BLK 6
#define DT_REG 8
#define DT_LNK 10
#define DT_SOCK 12
#define _DIRENT_HAVE_D_TYPE 1
#define _DIRENT_HAVE_D_RECLEN 1
#define _DIRENT_HAVE_D_OFF 1
typedef struct __mirage_DIR DIR;
DIR *opendir(const char *);
DIR *fdopendir(int);
struct dirent *readdir(DIR *);
int closedir(DIR *);
int dirfd(DIR *);
void rewinddir(DIR *);
#define dirent64 dirent
#define readdir64 readdir
__END_DECLS
#endif /* _MIRAGE_DIRENT_H */
