#include <dirent.h>
#include <fcntl.h>
#include <unistd.h>
#include <sys/stat.h>
#include <stdlib.h>
#include <errno.h>
#include <mirage/syscall.h>
struct __mirage_DIR { int fd; struct dirent entry; };
DIR *fdopendir(int fd){struct stat st;if(fstat(fd,&st)<0)return 0;if(!S_ISDIR(st.st_mode)){errno=ENOTDIR;return 0;}DIR *d=malloc(sizeof *d);if(d)d->fd=fd;return d;}
DIR *opendir(const char *p){int fd=open(p,O_RDONLY|O_DIRECTORY|O_CLOEXEC);if(fd<0)return 0;DIR *d=fdopendir(fd);if(!d){int e=errno;close(fd);errno=e;}return d;}
struct dirent *readdir(DIR *d){if(!d){errno=EBADF;return 0;}unsigned long r=mirage_syscall6(MIRAGE_SYS_GETDENTS64,(unsigned long)d->fd,(unsigned long)&d->entry,1,sizeof d->entry,0,0);int e=mirage_error_to_errno(r);if(e){errno=e;return 0;}if(!r)return 0;if(r!=1){errno=EIO;return 0;}return &d->entry;}
int closedir(DIR *d){if(!d){errno=EBADF;return -1;}int r=close(d->fd);free(d);return r;}
int dirfd(DIR *d){if(!d){errno=EBADF;return -1;}return d->fd;}
void rewinddir(DIR *d){if(d)(void)lseek(d->fd,0,SEEK_SET);}

