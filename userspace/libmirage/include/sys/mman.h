#ifndef _MIRAGE_SYS_MMAN_H
#define _MIRAGE_SYS_MMAN_H
#include <sys/types.h>
#include <features.h>
__BEGIN_DECLS
#define PROT_NONE 0
#define PROT_READ 1
#define PROT_WRITE 2
#define PROT_EXEC 4
#define MAP_SHARED 1
#define MAP_PRIVATE 2
#define MAP_FIXED 16
#define MAP_ANONYMOUS 32
#define MAP_ANON MAP_ANONYMOUS
#define MAP_FAILED ((void *)-1)
void *mmap(void *,size_t,int,int,int,off_t);
int munmap(void *,size_t);
__END_DECLS
#endif
